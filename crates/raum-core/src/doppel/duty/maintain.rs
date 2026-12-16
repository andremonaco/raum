//! maintain: one duty per dependency update that is not a plain merge (a
//! red, major, unclassified or long-conflicting Dependabot pull request, or
//! a critical or high security alert), followed until it is merged, fixed,
//! held or declined (plan 60 §3.2). Its subject is `update:<package>` or
//! `update:pr-<number>`, so an alert and the pull request that fixes it,
//! or a pull request and the one that supersedes it, stay one duty.
//!
//! What code can decide alone is not followed one by one: a project's
//! routine updates (ready to merge, conflicting, alerts one fix can update)
//! are one duty with one line ([`batch`]). A duty of its own is for a pull
//! request whose checks fail, a major update and an unparsable one, and it
//! speaks only once its step decided something the developer can act on.
//!
//! Code reads the Dependabot pull requests and the alerts the watches
//! already list, and moves the duties from them alone. The step is shown
//! only what code made: the package and versions parsed from the title
//! (checked, never the raw title), the bump, the check names and what
//! raum's log reducer counted in their failures, the alert's severity, id
//! and fixed version, and where the project uses the package. No pull
//! request body, release notes, advisory text or log line reaches it, so
//! its answer is not outside-derived and a `fix` may start on its own where
//! fixes may.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod batch;

pub use super::work::{ACTION_FIX, ACTION_INVESTIGATE};
use super::work::{
    ASK_STEP, Card, CardInput, Choice, Decision, PROPOSED_STEP, clip, new_duty, tell_decided,
};
use super::{
    ACTION_DONE, ACTION_DROP, Actor, DAY_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource,
    NewDuty, Tell, one_line, str_at, work_title,
};
use crate::config::Autonomy;
use crate::doppel::logs::LogDigest;
use crate::doppel::prompts::block;
use crate::doppel::secrets::redact_text;
use crate::doppel::{WATCH_DEPENDABOT_PRS, WATCH_SECURITY_ALERTS};
use crate::usage::time::parse_rfc3339_ms;

/// A pull request that cannot be merged counts as conflicting once it is
/// this old.
pub const CONFLICT_GRACE_MS: u64 = DAY_MS;
/// How much of one failed run's log is read.
pub const LOG_CAP: usize = 4 * 1024 * 1024;
/// Failed runs read for one step.
pub const RUNS_READ: usize = 3;
/// Lines of the project's use of the package the step is shown.
pub const MAX_USAGE_LINES: usize = 20;
/// When an alert with no fixed version is looked at again.
pub const NO_FIX_RETRY_MS: u64 = 7 * DAY_MS;

/// maintain's own ⋯ entries.
pub const ACTION_HOLD: &str = "hold";
/// Leave one package out of the batch's fix, or take it back in; the
/// package is the action's `arg`.
pub const ACTION_CHOOSE: &str = "choose";

const STEP_HELD: &str = "held";
const STEP_MERGED: &str = "merged";
const STEP_CHECKS: &str = "checks";
const STEP_NO_FIX: &str = "no_fix";
const SIGNATURES_PER_CHECK: usize = 3;

// ---- what a title says ---------------------------------------------------

/// How far a version moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bump {
    Patch,
    Minor,
    Major,
}

impl Bump {
    fn word(self) -> &'static str {
        match self {
            Self::Patch => "patch",
            Self::Minor => "minor",
            Self::Major => "major",
        }
    }
}

/// Classify a Dependabot title ("Bump serde from 1.0.1 to 1.0.2"). Grouped
/// updates and anything unparsable return `None` and are never auto-merged.
#[must_use]
pub fn bump_of(title: &str) -> Option<Bump> {
    let lower = title.to_ascii_lowercase();
    let from = lower.split(" from ").nth(1)?;
    let (old, rest) = from.split_once(" to ")?;
    let new = rest.split_whitespace().next()?;
    // A prerelease or build-tagged version (`2.0.0-rc.1`) is not a plain
    // bump: its three numbers say nothing about what changed.
    let parse = |v: &str| -> Option<[u64; 3]> {
        let mut parts = v.strip_prefix('v').unwrap_or(v).split('.');
        let mut next = || {
            let part = parts.next()?;
            if !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            part.parse().ok()
        };
        let version = [next()?, next()?, next()?];
        parts.next().is_none().then_some(version)
    };
    let (old, new) = (parse(old.trim())?, parse(new)?);
    if new <= old {
        return None;
    }
    Some(if old[0] != new[0] {
        Bump::Major
    } else if old[1] != new[1] {
        // In 0.x a minor bump may break, by semver's own rules.
        if old[0] == 0 {
            Bump::Major
        } else {
            Bump::Minor
        }
    } else {
        Bump::Patch
    })
}

/// A package name the step may be shown: `^[A-Za-z0-9@/._-]{1,100}$`.
#[must_use]
pub fn package_ok(name: &str) -> bool {
    (1..=100).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@/._-".contains(&b))
}

/// A version the step may be shown.
fn version_ok(v: &str) -> bool {
    (1..=40).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

/// What a Dependabot title says, checked: the package and the two
/// versions. `None` for a grouped or unparsable title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    pub package: String,
    pub from: String,
    pub to: String,
}

#[must_use]
pub fn update_of(title: &str) -> Option<Update> {
    // ASCII lowercasing keeps every byte where it was.
    let lower = title.to_ascii_lowercase();
    let at = lower.find(" from ")?;
    let package = title[..at].split_whitespace().last()?;
    let rest = &title[at + " from ".len()..];
    let to_at = rest.to_ascii_lowercase().find(" to ")?;
    let from = rest[..to_at].trim();
    let to = rest[to_at + " to ".len()..].split_whitespace().next()?;
    (package_ok(package) && version_ok(from) && version_ok(to)).then(|| Update {
        package: package.to_string(),
        from: from.to_string(),
        to: to.to_string(),
    })
}

// ---- what the watches read -------------------------------------------------

/// A pull request's checks, rolled up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    Green,
    Pending,
    Red,
    /// The PR has no checks at all — never treated as green.
    #[default]
    None,
}

impl Checks {
    fn word(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Pending => "pending",
            Self::Red => "red",
            Self::None => "none",
        }
    }
}

/// A failing check: its name and the Actions run it ran in, if any.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FailingCheck {
    pub name: String,
    pub run_id: Option<u64>,
}

/// The Actions run id in a check's `detailsUrl`
/// (`…/actions/runs/<id>/job/<id>`).
#[must_use]
pub fn run_id(details_url: &str) -> Option<u64> {
    let (_, rest) = details_url.split_once("/actions/runs/")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// One open Dependabot pull request, as maintain needs it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdatePr {
    pub number: u64,
    /// Never shown to a model; parsed by [`update_of`].
    pub title: String,
    pub url: String,
    pub head_sha: String,
    pub head_ref: String,
    pub created_ms: u64,
    pub mergeable: bool,
    /// GitHub says it conflicts (not merely "not known yet").
    pub conflicting: bool,
    pub draft: bool,
    pub checks: Checks,
    pub failing: Vec<FailingCheck>,
}

impl UpdatePr {
    /// The duty's subject for it.
    #[must_use]
    pub fn subject(&self) -> String {
        update_of(&self.title).map_or_else(
            || format!("update:pr-{}", self.number),
            |u| format!("update:{}", u.package),
        )
    }
}

/// One Dependabot alert.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AlertRow {
    pub number: u64,
    /// `critical`, `high`, `medium`, `low`.
    pub severity: String,
    pub package: String,
    pub ecosystem: String,
    pub ghsa: String,
    /// The first fixed version, empty when there is none yet.
    pub patched: String,
    /// `open`, `fixed`, `dismissed`, `auto_dismissed`.
    pub state: String,
    pub dismissed_reason: String,
    pub updated_ms: u64,
}

/// A GHSA id the step may be shown.
fn ghsa_ok(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 4
        && parts[0] == "GHSA"
        && parts[1..]
            .iter()
            .all(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// One alert from `gh api repos/{owner}/{repo}/dependabot/alerts[/N]`.
/// Anything that is not a plain name, id or version is left empty.
#[must_use]
pub fn parse_alert(alert: &Value) -> Option<AlertRow> {
    let number = alert.get("number").and_then(Value::as_u64)?;
    let keep = |s: &str, ok: fn(&str) -> bool| if ok(s) { s.to_string() } else { String::new() };
    Some(AlertRow {
        number,
        severity: str_at(alert, &["security_advisory", "severity"]).to_ascii_lowercase(),
        package: keep(
            str_at(alert, &["dependency", "package", "name"]),
            package_ok,
        ),
        ecosystem: keep(
            str_at(alert, &["dependency", "package", "ecosystem"]),
            package_ok,
        ),
        ghsa: keep(str_at(alert, &["security_advisory", "ghsa_id"]), ghsa_ok),
        patched: keep(
            str_at(
                alert,
                &[
                    "security_vulnerability",
                    "first_patched_version",
                    "identifier",
                ],
            ),
            version_ok,
        ),
        state: str_at(alert, &["state"]).to_ascii_lowercase(),
        dismissed_reason: str_at(alert, &["dismissed_reason"]).replace('_', " "),
        updated_ms: parse_rfc3339_ms(str_at(alert, &["updated_at"]))
            .and_then(|ms| u64::try_from(ms).ok())
            .unwrap_or(0),
    })
}

#[must_use]
pub fn parse_alerts(json: &Value) -> Vec<AlertRow> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(parse_alert)
        .collect()
}

impl AlertRow {
    /// Critical or high: what opens a duty.
    #[must_use]
    pub fn severe(&self) -> bool {
        matches!(self.severity.as_str(), "critical" | "high")
    }

    /// The duty's subject for it: its package's.
    #[must_use]
    pub fn subject(&self) -> String {
        format!("update:{}", self.package)
    }
}

// ---- what doppel asks of a pull request on its own ---------------------------

/// How long a Dependabot pull request conflicts before doppel asks
/// Dependabot to rebase it: Dependabot often rebases on its own first.
pub const REBASE_AFTER_MS: u64 = 2 * 60 * 60 * 1000;

/// What doppel asked of one Dependabot pull request on its own, at its
/// head: each at most once per head commit. Kept in the ledger
/// (`Ledger::nudged`) while the pull request is listed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Nudged {
    /// The head commit the flags below are for.
    pub head: String,
    /// When doppel first saw it conflict at this head; 0 while it does not.
    pub conflicting_since: u64,
    /// It asked Dependabot to rebase it at this head.
    pub rebase: bool,
    /// It re-ran the failed checks at this head.
    pub rerun: bool,
}

/// What doppel asks of a Dependabot pull request on its own, where the
/// developer let it handle maintenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nudge {
    /// Comment `@dependabot rebase` (and nothing else).
    Rebase,
    /// Re-run the failed jobs of these Actions runs.
    Rerun(Vec<u64>),
}

/// Track `pr` in `seen` and say what, if anything, to ask of it now: a
/// rebase once it conflicted for [`REBASE_AFTER_MS`], or, with every
/// failing check in an Actions run, one re-run of the failed jobs. Each at
/// most once per head commit, and only for a pull request doppel would
/// merge once green (`in_range`: its bump is within what the developer
/// lets it merge). Marks what it returns as asked: a crash may lose an
/// ask, never repeat it.
pub fn nudge(pr: &UpdatePr, seen: &mut Nudged, in_range: bool, now_ms: u64) -> Option<Nudge> {
    if seen.head != pr.head_sha {
        *seen = Nudged {
            head: pr.head_sha.clone(),
            ..Nudged::default()
        };
    }
    if pr.conflicting {
        if seen.conflicting_since == 0 {
            seen.conflicting_since = now_ms;
        }
    } else {
        seen.conflicting_since = 0;
    }
    if !in_range || pr.draft || pr.head_sha.is_empty() || !pr.head_ref.starts_with("dependabot/") {
        return None;
    }
    if pr.conflicting {
        if seen.rebase || now_ms.saturating_sub(seen.conflicting_since) < REBASE_AFTER_MS {
            return None;
        }
        seen.rebase = true;
        return Some(Nudge::Rebase);
    }
    if pr.checks != Checks::Red || seen.rerun || pr.failing.is_empty() {
        return None;
    }
    let mut runs: Vec<u64> = Vec::new();
    for check in &pr.failing {
        let run = check.run_id?;
        if !runs.contains(&run) {
            runs.push(run);
        }
    }
    seen.rerun = true;
    Some(Nudge::Rerun(runs))
}

// ---- opening ---------------------------------------------------------------

/// Why an update needs a decision rather than a merge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardReason {
    /// Its checks fail.
    Failing,
    /// A major version, or a minor one in `0.x`.
    Major,
    /// Grouped, a prerelease or unparsable, and its checks are done.
    Unclassified,
    /// It has not been mergeable for a day.
    Conflict,
}

impl HardReason {
    fn line(self) -> &'static str {
        match self {
            Self::Failing => "Its checks fail.",
            Self::Major => "A major update.",
            Self::Unclassified => "Not a plain version update.",
            Self::Conflict => "It cannot be merged as it is.",
        }
    }
}

/// Whether `pr` needs a decision, and why. Green patch and minor updates
/// do not: auto-merge (or the developer) takes them as they are. Pending
/// checks wait.
#[must_use]
pub fn classify(pr: &UpdatePr, now_ms: u64) -> Option<HardReason> {
    if pr.draft {
        return None;
    }
    match pr.checks {
        Checks::Red => return Some(HardReason::Failing),
        Checks::Pending => return None,
        Checks::Green | Checks::None => {}
    }
    if pr.conflicting && now_ms.saturating_sub(pr.created_ms) >= CONFLICT_GRACE_MS {
        return Some(HardReason::Conflict);
    }
    match bump_of(&pr.title) {
        Some(Bump::Major) => Some(HardReason::Major),
        None => Some(HardReason::Unclassified),
        Some(Bump::Patch | Bump::Minor) => None,
    }
}

/// What a maintain duty remembers, on `Duty.detail`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MaintainDetail {
    pub package: String,
    pub pr: Option<u64>,
    pub url: String,
    pub head_sha: String,
    pub head_ref: String,
    pub from: String,
    pub to: String,
    pub bump: Option<Bump>,
    pub reason: Option<HardReason>,
    pub checks: Checks,
    pub mergeable: bool,
    /// Names of the failing checks.
    pub failing: Vec<String>,
    pub alert: Option<u64>,
    pub severity: String,
    pub ghsa: String,
    pub patched: String,
    /// What it was held on (`head|patched`); a change wakes it.
    pub held_on: String,
    /// What doppel decided last (`sha`: the head it was decided for).
    pub decision: Option<Decision>,
    pub decided_ms: u64,
    /// The head an investigation doppel started on its own was for (plan
    /// 60 P6.3): at most one per head.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub investigated_sha: String,
}

impl MaintainDetail {
    #[must_use]
    pub fn of(duty: &Duty) -> Self {
        duty.detail_as()
    }

    fn take_pr(&mut self, pr: &UpdatePr, now_ms: u64) {
        let update = update_of(&pr.title);
        self.pr = Some(pr.number);
        self.url.clone_from(&pr.url);
        self.head_sha.clone_from(&pr.head_sha);
        self.head_ref = if package_ok(&pr.head_ref) {
            pr.head_ref.clone()
        } else {
            String::new()
        };
        self.bump = bump_of(&pr.title);
        self.reason = classify(pr, now_ms);
        self.checks = pr.checks;
        self.mergeable = pr.mergeable;
        self.failing = pr
            .failing
            .iter()
            .map(|c| one_line(&redact_text(&c.name)))
            .map(|n| clip(&n, 80))
            .collect();
        if let Some(u) = update {
            self.package = u.package;
            self.from = u.from;
            self.to = u.to;
        }
    }

    fn take_alert(&mut self, alert: &AlertRow) {
        self.alert = Some(alert.number);
        self.severity.clone_from(&alert.severity);
        self.ghsa.clone_from(&alert.ghsa);
        self.patched.clone_from(&alert.patched);
        if self.package.is_empty() {
            self.package.clone_from(&alert.package);
        }
    }

    fn held_key(&self) -> String {
        format!("{}|{}", self.head_sha, self.patched)
    }
}

fn alert_key(number: u64) -> String {
    format!("{WATCH_SECURITY_ALERTS}:{number}")
}

fn pr_title(pr: &UpdatePr) -> String {
    match update_of(&pr.title) {
        Some(u) => format!(
            "Dependabot #{} ({} {} → {})",
            pr.number, u.package, u.from, u.to
        ),
        None => format!("Dependabot #{}", pr.number),
    }
}

fn alert_title(alert: &AlertRow) -> String {
    let severity = match alert.severity.as_str() {
        "critical" => "Critical",
        _ => "High",
    };
    if alert.ghsa.is_empty() {
        format!("{severity} alert in {}", alert.package)
    } else {
        format!("{severity} alert in {} ({})", alert.package, alert.ghsa)
    }
}

/// A duty for a pull request that needs a decision a model helps with. One
/// that only conflicts is the batch's ([`batch`]): code knows what settles
/// it.
#[must_use]
pub fn opens_pr(pr: &UpdatePr, now_ms: u64) -> Option<NewDuty> {
    let reason = classify(pr, now_ms).filter(|r| *r != HardReason::Conflict)?;
    let mut new = new_duty(DutyKind::Maintain, &pr.subject(), &pr_title(pr), now_ms)?;
    let mut detail = MaintainDetail::default();
    detail.take_pr(pr, now_ms);
    new.result = Some(reason.line().to_string());
    new.created_at_ms = Some(pr.created_ms).filter(|t| *t > 0);
    new.set_detail(&detail);
    Some(new)
}

/// A duty for an open critical or high alert, with the pull request that
/// fixes it when there is one. An alert with no fixed version waits a week
/// at a time.
#[must_use]
pub fn opens_alert(alert: &AlertRow, pr: Option<&UpdatePr>, now_ms: u64) -> Option<NewDuty> {
    if alert.state != "open" || !alert.severe() || alert.package.is_empty() {
        return None;
    }
    let mut new = new_duty(
        DutyKind::Maintain,
        &alert.subject(),
        &alert_title(alert),
        now_ms,
    )?;
    let mut detail = MaintainDetail::default();
    detail.take_alert(alert);
    if let Some(pr) = pr {
        detail.take_pr(pr, now_ms);
    }
    new.anchor.keys = vec![alert_key(alert.number)];
    new.result = Some(alert_line(&detail));
    if detail.patched.is_empty() && pr.is_none() {
        new.state = DutyState::Waiting;
        new.next_actor = Actor::Outside;
        new.step = STEP_NO_FIX.to_string();
    }
    new.set_detail(&detail);
    Some(new)
}

fn alert_line(detail: &MaintainDetail) -> String {
    if detail.patched.is_empty() {
        "No fixed version yet.".to_string()
    } else {
        format!("Fixed in {}.", detail.patched)
    }
}

// ---- moving a followed duty ------------------------------------------------

/// The followed pull request after it left the open list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosedPr {
    pub number: u64,
    pub merged: bool,
}

/// What this beat shows about one duty's update.
#[derive(Debug, Clone, Copy, Default)]
pub struct Seen<'a> {
    /// The newest open pull request with the duty's subject.
    pub pr: Option<&'a UpdatePr>,
    /// The followed pull request, read after it left the open list.
    pub closed: Option<ClosedPr>,
    /// The linked alert, or one for the package that just appeared.
    pub alert: Option<&'a AlertRow>,
}

fn set(duty: &mut Duty, state: DutyState, actor: Actor, step: &str, result: String) {
    duty.state = state;
    duty.next_actor = actor;
    duty.step = step.to_string();
    duty.retry_at_ms = None;
    duty.result = Some(result);
}

/// Settled: done, whoever was to act next.
fn done(duty: &mut Duty, step: &str, result: String) {
    let actor = duty.next_actor;
    set(duty, DutyState::Done, actor, step, result);
}

fn ask(duty: &mut Duty, result: String) {
    set(duty, DutyState::Open, Actor::Doppel, ASK_STEP, result);
    duty.attempts = 0;
}

/// Bring a followed duty up to what this beat shows. Returns whether the
/// developer is told (a new line); a replayed beat changes nothing.
pub fn advance(duty: &mut Duty, seen: &Seen<'_>, now_ms: u64) -> bool {
    let mut detail = MaintainDetail::of(duty);
    let before = (duty.state, duty.step.clone(), duty.result.clone());
    // The alert decides first: once GitHub closes it, the work is done.
    if let Some(alert) = seen.alert {
        if detail.alert.is_none() && alert.state == "open" && alert.severe() {
            detail.take_alert(alert);
            if !duty.anchor.keys.contains(&alert_key(alert.number)) {
                duty.anchor.keys.push(alert_key(alert.number));
            }
        }
        if detail.alert == Some(alert.number) {
            match alert.state.as_str() {
                "fixed" => {
                    done(duty, "fixed", "The alert is fixed. Done.".into());
                    return finish(duty, &detail, &before, now_ms);
                }
                "dismissed" | "auto_dismissed" => {
                    let why = if alert.dismissed_reason.is_empty() {
                        "Dismissed on GitHub.".to_string()
                    } else {
                        format!(
                            "Dismissed on GitHub ({}).",
                            one_line(&redact_text(&alert.dismissed_reason))
                        )
                    };
                    done(duty, "dismissed", why);
                    return finish(duty, &detail, &before, now_ms);
                }
                _ => {
                    if alert.patched != detail.patched {
                        detail.patched.clone_from(&alert.patched);
                    }
                }
            }
        }
    }
    let alert_open = detail.alert.is_some();
    if let Some(closed) = seen.closed.filter(|c| detail.pr == Some(c.number)) {
        if closed.merged {
            if alert_open {
                set(
                    duty,
                    DutyState::Waiting,
                    Actor::Outside,
                    STEP_MERGED,
                    format!(
                        "Updated with #{}; waiting for GitHub to close the alert.",
                        closed.number
                    ),
                );
            } else {
                done(
                    duty,
                    STEP_MERGED,
                    format!("Updated with #{}. Done.", closed.number),
                );
            }
            return finish(duty, &detail, &before, now_ms);
        }
        // Closed unmerged: a newer one for the package carries on below;
        // an open alert keeps the duty; else it is over.
        if seen.pr.is_none() {
            detail.pr = None;
            detail.head_sha.clear();
            if alert_open {
                ask(
                    duty,
                    format!("#{} was closed; the alert is still open.", closed.number),
                );
            } else {
                done(
                    duty,
                    "closed",
                    format!("#{} was closed. Done.", closed.number),
                );
            }
            return finish(duty, &detail, &before, now_ms);
        }
    }
    if let Some(pr) = seen.pr {
        let replaced = detail.pr.filter(|n| *n != pr.number);
        let changed = detail.pr != Some(pr.number)
            || detail.head_sha != pr.head_sha
            || detail.checks != pr.checks;
        if changed {
            detail.take_pr(pr, now_ms);
            let held = duty.step == STEP_HELD;
            match (detail.reason, pr.checks) {
                (_, Checks::Pending) => set(
                    duty,
                    DutyState::Waiting,
                    Actor::Outside,
                    STEP_CHECKS,
                    format!("#{} is running its checks.", pr.number),
                ),
                (Some(reason), _) => ask(
                    duty,
                    match replaced {
                        Some(old) => format!("#{} replaces #{old}. {}", pr.number, reason.line()),
                        None if held => format!("It changed since you held it. {}", reason.line()),
                        None => reason.line().to_string(),
                    },
                ),
                (None, _) if alert_open => set(
                    duty,
                    DutyState::Waiting,
                    Actor::Developer,
                    "mergeable",
                    format!("#{} fixes the alert and is ready to merge.", pr.number),
                ),
                (None, _) => done(
                    duty,
                    "plain",
                    format!("#{} is a plain update now. Done.", pr.number),
                ),
            }
        }
    } else if alert_open && detail.pr.is_none() {
        // An alert with no pull request: wait for a fixed version, then
        // decide.
        let key = detail.held_key();
        if detail.patched.is_empty() {
            if duty.step != STEP_NO_FIX {
                set(
                    duty,
                    DutyState::Waiting,
                    Actor::Outside,
                    STEP_NO_FIX,
                    "No fixed version yet.".into(),
                );
                duty.retry_at_ms = Some(now_ms + NO_FIX_RETRY_MS);
            }
        } else if duty.step == STEP_NO_FIX || (duty.step == STEP_HELD && detail.held_on != key) {
            ask(duty, alert_line(&detail));
        }
    }
    finish(duty, &detail, &before, now_ms)
}

/// Write the detail back; a line is due when state, step or result moved.
fn finish(
    duty: &mut Duty,
    detail: &MaintainDetail,
    before: &(DutyState, String, Option<String>),
    now_ms: u64,
) -> bool {
    duty.set_detail(detail);
    let told = (duty.state, &duty.step, &duty.result) != (before.0, &before.1, &before.2);
    if told {
        duty.evidence.push(Evidence {
            source: EvidenceSource::Code,
            at_ms: now_ms,
            text: duty.result.clone().unwrap_or_default(),
            ..Evidence::default()
        });
    }
    told
}

/// Whether what a duty of its own follows is the batch's now ([`batch`]):
/// an alert without a pull request, or a pull request code can decide
/// alone (ready to merge, or only conflicting). Never one the developer
/// holds, and never while its checks run. `pr`: the newest open pull
/// request with its subject, when that watch ran.
#[must_use]
pub fn belongs_to_batch(duty: &Duty, pr: Option<&UpdatePr>, now_ms: u64) -> bool {
    if !duty.state.is_live() || duty.step == STEP_HELD || batch::is_batch(duty) {
        return false;
    }
    let detail = MaintainDetail::of(duty);
    match pr {
        Some(pr) => {
            !pr.draft
                && pr.checks != Checks::Pending
                && matches!(classify(pr, now_ms), None | Some(HardReason::Conflict))
        }
        None => detail.pr.is_none() && detail.alert.is_some(),
    }
}

/// What a duty folded into the batch is left with.
pub const FOLDED: &str = "Followed with the project's other dependency updates.";

/// The developer holds it until it changes (a new head, a fixed version).
/// The developer put it on hold ([`hold`]), and nothing new joined it.
#[must_use]
pub fn held(duty: &Duty) -> bool {
    duty.step == STEP_HELD
}

pub fn hold(duty: &mut Duty) {
    if batch::is_batch(duty) {
        return batch::hold(duty);
    }
    let mut detail = MaintainDetail::of(duty);
    detail.held_on = detail.held_key();
    duty.set_detail(&detail);
    set(
        duty,
        DutyState::Waiting,
        Actor::Outside,
        STEP_HELD,
        "On hold until it changes.".into(),
    );
}

// ---- the step ----------------------------------------------------------------

/// What raum read for a step: its log counts and the project's use of the
/// package; after the run, how many lines each file the answer names has.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateMaterial {
    /// One line per failing check, from [`signature_line`].
    pub signatures: Vec<String>,
    /// `path:line: text`, redacted, at most [`MAX_USAGE_LINES`].
    pub usage: Vec<String>,
    /// Files the answer named → their line count (missing: not a file of
    /// the project). Filled by the runner before the answer is taken.
    pub files: BTreeMap<String, usize>,
    /// The repository's default branch, for a fix's prompt; not shown to
    /// the step.
    pub default_branch: String,
}

/// One failing check as the step sees it: counts, classes and project
/// places from the reducer, never a line of the log.
#[must_use]
pub fn signature_line(check: &str, digest: Option<&LogDigest>) -> String {
    let check = clip(&one_line(&redact_text(check)), 80);
    let Some(d) = digest else {
        return format!("{check}: failed (its log could not be read)");
    };
    let mut line = format!(
        "{check}: {} error{}",
        d.error_lines,
        if d.error_lines == 1 { "" } else { "s" }
    );
    let mut sigs: Vec<_> = d
        .signatures
        .iter()
        .filter(|s| s.class.is_some() || s.location.is_some())
        .collect();
    sigs.sort_by_key(|s| std::cmp::Reverse(s.count));
    for s in sigs.into_iter().take(SIGNATURES_PER_CHECK) {
        let class = s.class.as_deref().unwrap_or("error");
        match s.location.as_deref() {
            Some(at) => {
                let _ = write!(line, "; {class} at {at} ×{}", s.count);
            }
            None => {
                let _ = write!(line, "; {class} ×{}", s.count);
            }
        }
    }
    if d.truncated {
        line.push_str(" (log cut short)");
    }
    line
}

/// What the step is told the task is.
pub const TASK: &str = block!(DUTY, "maintain.task");

/// What the step decides between.
pub const CHOICES: &[Choice] = &[
    Choice::new(
        "merge",
        Actor::Developer,
        block!(DUTY, "maintain.merge"),
        "I suggest merging it",
    )
    .with_reason(),
    Choice::new(
        "fix",
        Actor::Developer,
        block!(DUTY, "maintain.fix"),
        "I suggest a fix",
    )
    .with_places(),
    Choice::new(
        "rerun",
        Actor::Developer,
        block!(DUTY, "maintain.rerun"),
        "I suggest re-running its checks",
    )
    .with_reason(),
    Choice::new(
        "rebase",
        Actor::Developer,
        block!(DUTY, "maintain.rebase"),
        "I suggest rebasing it",
    ),
    Choice::new(
        "hold",
        Actor::Outside,
        block!(DUTY, "maintain.hold"),
        "I suggest holding it",
    )
    .with_reason(),
    Choice::new(
        "decline",
        Actor::Developer,
        block!(DUTY, "maintain.decline"),
        "I suggest declining it",
    )
    .with_reason(),
];

/// What the step is told `summary` is.
pub const SUMMARY: &str = block!(DUTY, "maintain.summary");

/// What the step is shown (`build_maintain_prompt`, plan 60 §3.6): code-made
/// input only.
#[must_use]
pub fn shown(duty: &Duty, material: &UpdateMaterial) -> String {
    let d = MaintainDetail::of(duty);
    let mut p = String::with_capacity(4 * 1024);
    p.push_str("# The update\n");
    if let Some(n) = d.pr {
        let what = if d.package.is_empty() {
            "a grouped or unparsed update".to_string()
        } else {
            format!("{} {} → {}", d.package, d.from, d.to)
        };
        let _ = writeln!(
            p,
            "Dependabot #{n}: {what} — {} bump; checks {}; {}",
            d.bump.map_or("unknown", Bump::word),
            d.checks.word(),
            if d.mergeable {
                "mergeable"
            } else {
                "cannot be merged as it is"
            }
        );
    }
    if let Some(n) = d.alert {
        let _ = writeln!(
            p,
            "Security alert #{n}: {} in {}{}; {}",
            d.severity,
            d.package,
            if d.ghsa.is_empty() {
                String::new()
            } else {
                format!(" ({})", d.ghsa)
            },
            if d.patched.is_empty() {
                "no fixed version yet".to_string()
            } else {
                format!("fixed in {}", d.patched)
            }
        );
    }
    if !material.signatures.is_empty() {
        p.push_str("Failing checks, counted by raum:\n");
        for s in &material.signatures {
            let _ = writeln!(p, "- {s}");
        }
    }
    if !d.package.is_empty() && !material.usage.is_empty() {
        let _ = writeln!(p, "Where this project uses {}:", d.package);
        for u in material.usage.iter().take(MAX_USAGE_LINES) {
            let _ = writeln!(p, "{u}");
        }
    }
    p
}

/// What is the kind's own once the one apply took the answer: the head it
/// was decided for, and a hold waits until the update changes.
pub(super) fn decided(duty: &mut Duty, mut decision: Decision, now_ms: u64) -> Vec<Tell> {
    let mut detail = MaintainDetail::of(duty);
    decision.sha.clone_from(&detail.head_sha);
    if decision.kind == "hold" {
        detail.held_on = detail.held_key();
        duty.step = STEP_HELD.to_string();
    }
    detail.decided_ms = now_ms;
    // Only what the developer can act on is said: a hold waits for
    // something outside and stays on the list of what doppel follows.
    let told = if duty.next_actor == Actor::Developer {
        vec![tell_decided(duty, &decision)]
    } else {
        Vec::new()
    };
    detail.decision = Some(decision);
    duty.set_detail(&detail);
    told
}

/// Whether the last answer asked for a fix of the head it was decided for.
#[must_use]
pub fn wants_fix(duty: &Duty) -> bool {
    let d = MaintainDetail::of(duty);
    duty.state.is_live()
        && duty.step == PROPOSED_STEP
        && d.decision
            .is_some_and(|dec| dec.kind == "fix" && dec.sha == d.head_sha)
}

/// The step said `fix` but code confirmed no place in the project for it,
/// and investigations may start on their own here (plan 60 P6.3): one
/// read-only investigation, once per head. It has the web unless the
/// project switched `research_web` off (plan 70 A7, revised 2026-12-07).
#[must_use]
pub fn wants_investigation(duty: &Duty, research: Autonomy) -> bool {
    let d = MaintainDetail::of(duty);
    research == Autonomy::Auto
        && wants_fix(duty)
        && d.decision.as_ref().is_some_and(|dec| dec.places.is_empty())
        && d.investigated_sha != d.head_sha
}

/// Remember that an investigation started on its own for `duty`'s head.
/// `false` (nothing written) when one already did.
pub fn mark_investigated(duty: &mut Duty) -> bool {
    let mut d = MaintainDetail::of(duty);
    if d.head_sha.is_empty() || d.investigated_sha == d.head_sha {
        return false;
    }
    d.investigated_sha.clone_from(&d.head_sha);
    duty.set_detail(&d);
    true
}

// ---- the developer's clicks ----------------------------------------------------

/// The ⋯ entries of a live maintain duty.
#[must_use]
pub fn actions(duty: &Duty) -> Vec<&'static str> {
    if batch::is_batch(duty) {
        return batch::actions(duty);
    }
    if !duty.state.is_live() {
        return Vec::new();
    }
    vec![
        ACTION_INVESTIGATE,
        ACTION_FIX,
        ACTION_HOLD,
        ACTION_DONE,
        ACTION_DROP,
    ]
}

/// The fix prompt (plan 60 §3.2, exact for a pull request); `default` is
/// the repository's default branch. `build_fix_prompt` adds the usual
/// tail.
fn fix_prompt(duty: &Duty, default: &str) -> String {
    let d = MaintainDetail::of(duty);
    let places = d.decision.map(|dec| dec.places).unwrap_or_default();
    match d.pr {
        Some(n) => {
            let mut signatures = d
                .failing
                .iter()
                .map(|c| format!("- {c}"))
                .collect::<Vec<_>>();
            signatures.extend(places.iter().map(|p| format!("- {p}")));
            if signatures.is_empty() {
                signatures.push("- (no failing check named)".to_string());
            }
            let package = if d.package.is_empty() {
                "its packages".to_string()
            } else {
                d.package.clone()
            };
            format!(
                "Dependabot pull request #{n} updates {package} from {} to {} and its checks \
                 fail:\n{}\nFetch its branch ({}) into this worktree, make the project build and \
                 pass its checks on the new version, commit, and open a pull request against \
                 {default} that supersedes #{n} (say so in its description).",
                if d.from.is_empty() { "?" } else { &d.from },
                if d.to.is_empty() { "?" } else { &d.to },
                signatures.join("\n"),
                if d.head_ref.is_empty() {
                    format!("of #{n}")
                } else {
                    d.head_ref.clone()
                },
            )
        }
        None => format!(
            "Security alert #{}: {} in {}{} is fixed in {}.\nUpdate {} to {} or later in this \
             project{}, make it build and pass its checks, commit, and open a pull request \
             against {default}.",
            d.alert.unwrap_or_default(),
            d.severity,
            d.package,
            if d.ghsa.is_empty() {
                String::new()
            } else {
                format!(" ({})", d.ghsa)
            },
            if d.patched.is_empty() {
                "a later version"
            } else {
                &d.patched
            },
            d.package,
            if d.patched.is_empty() {
                "a fixed version"
            } else {
                &d.patched
            },
            if places.is_empty() {
                String::new()
            } else {
                format!(" (start at {})", places.join(", "))
            },
        ),
    }
}

/// The card a fix or an investigation of the update works on: its title,
/// why and where to look; its fix opens a pull request against
/// `input.default_branch`. It stands for the update and its alert.
pub(super) fn card(duty: &Duty, input: &CardInput) -> Result<Card, &'static str> {
    if batch::is_batch(duty) {
        return batch::card(duty, input);
    }
    let d = MaintainDetail::of(duty);
    let prompt = fix_prompt(duty, input.default_branch);
    let watch = if d.pr.is_some() {
        WATCH_DEPENDABOT_PRS
    } else {
        WATCH_SECURITY_ALERTS
    };
    let title = if d.package.is_empty() {
        format!("Make {} pass", work_title(duty))
    } else if d.to.is_empty() {
        format!("Update {} past its security alert", d.package)
    } else {
        format!("Update {} to {}", d.package, d.to)
    };
    let decision = d.decision.unwrap_or_default();
    let why = if decision.summary.is_empty() {
        duty.result.clone().unwrap_or_default()
    } else {
        decision.summary
    };
    let mut evidence = decision.places;
    if evidence.is_empty() && !d.url.is_empty() {
        evidence.push(d.url);
    }
    let mut sources = vec![duty.subject.clone()];
    sources.extend(duty.anchor.keys.iter().cloned());
    Ok(Card {
        title: clip(&title, 100),
        why,
        evidence,
        prompt,
        watch,
        sources,
        per_duty: true,
        ..Card::default()
    })
}

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(duty: &Duty, _now_ms: u64) -> (String, String) {
    let title = work_title(duty);
    (
        format!("{title} needs a decision from you"),
        format!("{title} needs a decision from the developer"),
    )
}

#[cfg(test)]
mod tests;
