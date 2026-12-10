//! The routine updates of one project, as one duty: what code can decide
//! without a model, grouped by what settles it.
//!
//! - **merge**: a green, mergeable patch or minor Dependabot pull request
//!   that clears an open critical or high alert;
//! - **rebase**: a pull request that has conflicted for a day;
//! - **fix**: critical or high alerts with a fixed version and no pull
//!   request, which one fix can update together;
//! - **waiting**: alerts with no fixed version yet.
//!
//! Code decides what is in it and what its menu offers; it writes no
//! sentence for the developer. When there is something to do, a cheap run
//! with no tools is shown the groups (numbers, checked package names and
//! versions) and writes the one message ([`job`], [`apply_answer`]): once,
//! and again only for something new, at most once a day, at once for a new
//! critical alert. A
//! pull request whose checks fail, a major update and an unparsable one
//! keep their own duty and its model step ([`super`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::work::{
    ASK_STEP, BUDGET_WAIT, Card, CardInput, StepJob, clip, message_text, new_duty,
};
use super::super::{
    Actor, DAY_MS, Duty, DutyKind, DutyState, Evidence, EvidenceSource, NewDuty, Tell,
};
use super::{
    ACTION_CHOOSE, ACTION_FIX, ACTION_HOLD, ACTION_INVESTIGATE, AlertRow, Checks, HardReason,
    STEP_HELD, UpdatePr, alert_key, classify, update_of,
};
use crate::doppel::origin::Origin;
use crate::doppel::prompts::block;
use crate::doppel::{WATCH_DEPENDABOT_PRS, WATCH_SECURITY_ALERTS};

/// The subject of a project's one batch duty. Not `update:<package>`, so no
/// package name can collide with it.
pub const SUBJECT: &str = "updates:routine";
const TITLE: &str = "Dependency updates";
const STEP: &str = "batch";
/// It speaks about something new at most this often, except for a new
/// critical alert.
pub const RETELL_MS: u64 = DAY_MS;
/// Names listed in one sentence before "and N more".
const NAMED: usize = 4;
/// Member ids remembered as told.
const MAX_TOLD: usize = 400;

/// One pull request in the batch.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchPr {
    pub number: u64,
    /// Empty for a grouped or unparsed title.
    pub package: String,
    pub to: String,
    /// It clears a critical alert.
    pub critical: bool,
}

/// One package's open critical or high alerts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchAlert {
    pub package: String,
    /// `critical` when any of its alerts is, else `high`.
    pub severity: String,
    /// The highest fixed version its alerts name; empty when none has one.
    pub patched: String,
    pub ghsa: Vec<String>,
    pub numbers: Vec<u64>,
}

/// What the batch holds now, by what settles it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Members {
    pub merge: Vec<BatchPr>,
    pub rebase: Vec<BatchPr>,
    pub fix: Vec<BatchAlert>,
    pub waiting: Vec<BatchAlert>,
}

impl Members {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.actionable() && self.waiting.is_empty()
    }

    /// The developer can do something about it.
    #[must_use]
    pub fn actionable(&self) -> bool {
        !(self.merge.is_empty() && self.rebase.is_empty() && self.fix.is_empty())
    }

    /// One id per thing the developer can act on, and whether it is
    /// critical.
    fn ids(&self) -> Vec<(String, bool)> {
        let mut ids = Vec::new();
        for pr in &self.merge {
            ids.push((format!("merge:{}", pr.number), pr.critical));
        }
        for pr in &self.rebase {
            ids.push((format!("rebase:{}", pr.number), false));
        }
        for alert in &self.fix {
            ids.push((
                format!("fix:{}", alert.package),
                alert.severity == "critical",
            ));
        }
        ids
    }

    /// The fact keys it follows: every alert in it, and the Dependabot
    /// report when it holds a pull request.
    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .fix
            .iter()
            .chain(&self.waiting)
            .flat_map(|a| a.numbers.iter().copied().map(alert_key))
            .collect();
        if !(self.merge.is_empty() && self.rebase.is_empty()) {
            keys.push(format!("{WATCH_DEPENDABOT_PRS}:open"));
        }
        keys
    }
}

/// What a batch duty remembers, on `Duty.detail`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BatchDetail {
    #[serde(flatten)]
    pub members: Members,
    /// The ids the developer was told about.
    pub told: Vec<String>,
    pub told_ms: u64,
    /// The ids it was held on; one that is not among them wakes it.
    pub held: Vec<String>,
    /// The ids its step was last asked to write about.
    pub asked: Vec<String>,
    /// The last message its step wrote, and the ids it was about.
    pub message: String,
    pub written_for: Vec<String>,
    /// Packages the developer left out of the fix: no fix updates them,
    /// started by a click or on its own, until they take them back in.
    pub left_out: Vec<String>,
}

impl BatchDetail {
    #[must_use]
    pub fn of(duty: &Duty) -> Self {
        duty.detail_as()
    }

    /// The alerts a fix updates: those with a fixed version and no pull
    /// request, without the packages the developer left out.
    #[must_use]
    pub fn to_fix(&self) -> Vec<BatchAlert> {
        self.members
            .fix
            .iter()
            .filter(|a| !self.left_out.contains(&a.package))
            .cloned()
            .collect()
    }
}

/// Whether `duty` is a project's batch duty.
#[must_use]
pub fn is_batch(duty: &Duty) -> bool {
    duty.kind == DutyKind::Maintain && duty.subject == SUBJECT
}

// ---- collecting ------------------------------------------------------------

/// A version as numbers, for telling which fixed version is the highest.
fn version_key(v: &str) -> Vec<u64> {
    v.trim_start_matches('v')
        .split(['.', '-', '+'])
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// The batch's members from this beat's lists. `prs`: the open Dependabot
/// pull requests; `alerts`: the open alerts. `own(subject)`: an update with
/// that subject has its own live duty. `merged_by_raum(pr)`: raum merges it
/// itself (auto-merge), so the developer is not asked to.
#[must_use]
pub fn collect(
    prs: &[UpdatePr],
    alerts: &[AlertRow],
    own: impl Fn(&str) -> bool,
    merged_by_raum: impl Fn(&UpdatePr) -> bool,
    now_ms: u64,
) -> Members {
    // Per package: its open critical and high alerts.
    let mut by_package: BTreeMap<&str, BatchAlert> = BTreeMap::new();
    for alert in alerts
        .iter()
        .filter(|a| a.state == "open" && a.severe() && !a.package.is_empty())
    {
        let entry = by_package
            .entry(alert.package.as_str())
            .or_insert_with(|| BatchAlert {
                package: alert.package.clone(),
                severity: "high".to_string(),
                ..BatchAlert::default()
            });
        if alert.severity == "critical" {
            entry.severity = "critical".to_string();
        }
        if !alert.patched.is_empty()
            && (entry.patched.is_empty()
                || version_key(&alert.patched) > version_key(&entry.patched))
        {
            entry.patched.clone_from(&alert.patched);
        }
        if !alert.ghsa.is_empty() && !entry.ghsa.contains(&alert.ghsa) {
            entry.ghsa.push(alert.ghsa.clone());
        }
        entry.numbers.push(alert.number);
    }
    let mut members = Members::default();
    let mut with_pr: BTreeSet<String> = BTreeSet::new();
    let mut sorted: Vec<&UpdatePr> = prs.iter().collect();
    sorted.sort_by_key(|p| std::cmp::Reverse(p.number));
    for pr in sorted {
        let update = update_of(&pr.title);
        if let Some(u) = &update {
            with_pr.insert(u.package.clone());
        }
        if pr.draft || own(&pr.subject()) {
            continue;
        }
        let row = |critical: bool| BatchPr {
            number: pr.number,
            package: update
                .as_ref()
                .map(|u| u.package.clone())
                .unwrap_or_default(),
            to: update.as_ref().map(|u| u.to.clone()).unwrap_or_default(),
            critical,
        };
        match classify(pr, now_ms) {
            Some(HardReason::Conflict) => members.rebase.push(row(false)),
            None if pr.checks == Checks::Green && pr.mergeable && !merged_by_raum(pr) => {
                let alert = update
                    .as_ref()
                    .and_then(|u| by_package.get(u.package.as_str()));
                if let Some(alert) = alert {
                    members.merge.push(row(alert.severity == "critical"));
                }
            }
            _ => {}
        }
    }
    for (package, alert) in by_package {
        // A pull request for the package is on its way, or has its own duty.
        if with_pr.contains(package) || own(&format!("update:{package}")) {
            continue;
        }
        if alert.patched.is_empty() {
            members.waiting.push(alert);
        } else {
            members.fix.push(alert);
        }
    }
    let critical_first = |a: &BatchAlert| (a.severity != "critical", a.package.clone());
    members.fix.sort_by_key(critical_first);
    members.waiting.sort_by_key(critical_first);
    members
}

// ---- what its step is shown, and what it writes ------------------------------

/// "a, b and c", or "a, b, c, d and 5 more".
fn listed(names: &[String]) -> String {
    let (shown, more) = if names.len() > NAMED + 1 {
        (&names[..NAMED], names.len() - NAMED)
    } else {
        (names, 0)
    };
    let mut parts: Vec<String> = shown.to_vec();
    if more > 0 {
        parts.push(format!("{more} more"));
    }
    match parts.len() {
        0 => String::new(),
        1 => parts.remove(0),
        n => {
            let last = parts.remove(n - 1);
            format!("{} and {last}", parts.join(", "))
        }
    }
}

fn alert_name(alert: &BatchAlert) -> String {
    if alert.patched.is_empty() {
        alert.package.clone()
    } else {
        format!("{} {}", alert.package, alert.patched)
    }
}

/// What the step that writes the message is shown: the members by what
/// settles them, each line made by code from a number, a checked name and
/// a checked version, and what the message's menu offers. `told`: the ids
/// the developer already heard of; the others are marked new.
#[must_use]
pub fn shown(m: &Members, told: &[String]) -> String {
    let mark = |id: String| {
        if told.is_empty() || told.contains(&id) {
            ""
        } else {
            " (new since the last message)"
        }
    };
    let pr_line = |pr: &BatchPr| {
        if pr.package.is_empty() {
            format!("#{}: several packages", pr.number)
        } else {
            format!("#{}: {} to {}", pr.number, pr.package, pr.to)
        }
    };
    let alert_line = |a: &BatchAlert| {
        let n = a.numbers.len();
        format!(
            "{}: {}{} ({n} alert{})",
            a.severity,
            a.package,
            if a.patched.is_empty() {
                String::new()
            } else {
                format!(", fixed in {}", a.patched)
            },
            if n == 1 { "" } else { "s" }
        )
    };
    let mut p = String::from("# This project's routine dependency updates\n");
    if !m.merge.is_empty() {
        p.push_str(
            "Dependabot pull requests ready to merge (their checks pass, they can be merged, and \
             each clears an open security alert). The developer merges them on GitHub:\n",
        );
        for pr in &m.merge {
            let _ = writeln!(
                p,
                "- {}; clears a {} alert{}",
                pr_line(pr),
                if pr.critical { "critical" } else { "high" },
                mark(format!("merge:{}", pr.number))
            );
        }
    }
    if !m.fix.is_empty() {
        p.push_str(
            "Security alerts with a fixed version and no pull request. One fix in a worktree can \
             update them all in one pull request; the developer starts it with \"Fix in a \
             worktree\" in this message's menu:\n",
        );
        for a in &m.fix {
            let _ = writeln!(
                p,
                "- {}{}",
                alert_line(a),
                mark(format!("fix:{}", a.package))
            );
        }
    }
    if !m.rebase.is_empty() {
        p.push_str(
            "Dependabot pull requests that have conflicted with the base branch for more than a \
             day. The comment \"@dependabot rebase\" on a pull request brings it up to date:\n",
        );
        for pr in &m.rebase {
            let _ = writeln!(
                p,
                "- {}{}",
                pr_line(pr),
                mark(format!("rebase:{}", pr.number))
            );
        }
    }
    if !m.waiting.is_empty() {
        p.push_str("Security alerts with no fixed version yet (nothing to do but wait):\n");
        for a in &m.waiting {
            let _ = writeln!(p, "- {}", alert_line(a));
        }
    }
    p
}

/// The step that writes the batch's message: no tools, nothing but what
/// [`shown`] lists, and `message` as its whole answer.
#[must_use]
pub fn job(duty: &Duty, this_run: &str) -> Option<StepJob> {
    let detail = BatchDetail::of(duty);
    if !detail.members.actionable() {
        return None;
    }
    Some(StepJob {
        prompt: format!(
            "{this_run}\n# The task\n{}\n\n{}\n# Your job\n{}\n",
            block!(DUTY, "batch.task"),
            shown(&detail.members, &detail.told),
            block!(DUTY, "batch.job")
        ),
        schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["message"],
            "properties": { "message": { "type": "string" } },
        }),
        tool_less: true,
    })
}

/// The pull request numbers a text names (`#12`).
fn numbers_named(text: &str) -> Vec<u64> {
    text.split('#')
        .skip(1)
        .filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}

/// Take the message the step wrote: kept as it wrote it (redacted, cut
/// after a whole sentence), and refused when it names a pull request that
/// is not in the batch. The developer is told it, and it counts as told
/// for everything the batch holds now.
///
/// # Errors
/// Why the answer cannot be used (a failed try).
pub fn apply_answer(duty: &mut Duty, answer: &Value, now_ms: u64) -> Result<Vec<Tell>, String> {
    let mut detail = BatchDetail::of(duty);
    let message = answer
        .get("message")
        .and_then(Value::as_str)
        .and_then(message_text)
        .ok_or_else(|| "the answer has no message".to_string())?;
    let known: Vec<u64> = detail
        .members
        .merge
        .iter()
        .chain(&detail.members.rebase)
        .map(|pr| pr.number)
        .collect();
    if let Some(n) = numbers_named(&message)
        .into_iter()
        .find(|n| !known.contains(n))
    {
        return Err(format!(
            "the message names #{n}, which is not among these updates"
        ));
    }
    let ids: Vec<String> = detail.members.ids().into_iter().map(|(id, _)| id).collect();
    for id in &ids {
        if !detail.told.contains(id) {
            detail.told.push(id.clone());
        }
    }
    let extra = detail.told.len().saturating_sub(MAX_TOLD);
    detail.told.drain(..extra);
    detail.told_ms = now_ms;
    detail.written_for = ids;
    detail.message.clone_from(&message);
    duty.set_detail(&detail);
    duty.state = DutyState::Waiting;
    duty.next_actor = Actor::Developer;
    duty.step = STEP.to_string();
    duty.retry_at_ms = None;
    duty.origin = Origin::ModelFromProject;
    duty.result = Some(message.replace('\n', " "));
    duty.evidence.push(Evidence {
        source: EvidenceSource::Model,
        at_ms: now_ms,
        text: clip(&message.replace('\n', " "), 300),
        ..Evidence::default()
    });
    Ok(vec![Tell::of(duty, message)])
}

// ---- opening and moving ------------------------------------------------------

/// Where the duty stands for `members`: its state, who acts next, its step
/// and its line.
struct Standing {
    state: DutyState,
    actor: Actor,
    step: &'static str,
    result: Option<String>,
    /// A message is owed and its step starts afresh (runs and tries reset).
    ask: bool,
}

/// Put `members` into `detail` and say where the duty stands. `step`: the
/// duty's step before; `blocked`: its step gave up and waits for the
/// developer.
fn settle(
    detail: &mut BatchDetail,
    members: Members,
    step: &str,
    blocked: bool,
    now_ms: u64,
) -> Standing {
    let ids = members.ids();
    detail.members = members;
    let plain: Vec<String> = ids.iter().map(|(id, _)| id.clone()).collect();
    if detail.members.is_empty() {
        return Standing {
            state: DutyState::Done,
            actor: Actor::Developer,
            step: STEP,
            result: Some("Nothing left to merge, rebase or fix. Done.".to_string()),
            ask: false,
        };
    }
    if step == STEP_HELD && plain.iter().all(|id| detail.held.contains(id)) {
        return Standing {
            state: DutyState::Waiting,
            actor: Actor::Outside,
            step: STEP_HELD,
            result: Some(HELD.to_string()),
            ask: false,
        };
    }
    detail.held.clear();
    // The last message stands as the duty's line only while it is about
    // exactly what the batch holds; code writes no line of its own.
    let result = (detail.written_for == plain && !detail.message.is_empty())
        .then(|| detail.message.replace('\n', " "));
    if !detail.members.actionable() {
        return Standing {
            state: DutyState::Waiting,
            actor: Actor::Outside,
            step: STEP,
            result: None,
            ask: false,
        };
    }
    let news: Vec<&(String, bool)> = ids
        .iter()
        .filter(|(id, _)| !detail.told.contains(id))
        .collect();
    let due = !news.is_empty()
        && (detail.told_ms == 0
            || now_ms.saturating_sub(detail.told_ms) >= RETELL_MS
            || news.iter().any(|(_, critical)| *critical));
    let waiting = Standing {
        state: DutyState::Waiting,
        actor: Actor::Developer,
        step: STEP,
        result,
        ask: false,
    };
    if !due {
        return waiting;
    }
    // A message is owed. Its step is asked for once per set of news: one
    // that gave up is asked again only when something else is new.
    let asked_before = news.iter().all(|(id, _)| detail.asked.contains(id));
    if blocked && asked_before {
        return Standing {
            state: DutyState::Blocked,
            actor: Actor::Developer,
            step: ASK_STEP,
            result: None,
            ask: false,
        };
    }
    let ask = step != ASK_STEP || !asked_before;
    detail.asked.clone_from(&plain);
    Standing {
        state: DutyState::Open,
        actor: Actor::Doppel,
        step: ASK_STEP,
        result: waiting.result,
        ask,
    }
}

const HELD: &str = "On hold until something new comes up.";

/// The batch duty for `members`. `None` when there is nothing in it. It
/// says nothing by itself: when there is something for the developer to
/// do, it asks for the step that writes its message ([`job`]).
#[must_use]
pub fn opens(members: Members, now_ms: u64) -> Option<NewDuty> {
    if members.is_empty() {
        return None;
    }
    let mut new = new_duty(DutyKind::Maintain, SUBJECT, TITLE, now_ms)?;
    let mut detail = BatchDetail::default();
    let at = settle(&mut detail, members, "", false, now_ms);
    new.state = at.state;
    new.next_actor = at.actor;
    new.step = at.step.to_string();
    new.result = at.result;
    new.anchor.keys = detail.members.keys();
    new.set_detail(&detail);
    Some(new)
}

/// Bring the batch duty up to this beat's `members`. Never a message: the
/// step writes it.
pub fn advance(duty: &mut Duty, members: Members, now_ms: u64) {
    let mut detail = BatchDetail::of(duty);
    let blocked = duty.state == DutyState::Blocked;
    let at = settle(&mut detail, members, &duty.step.clone(), blocked, now_ms);
    if at.ask {
        duty.runs = 0;
        duty.attempts = 0;
        duty.retry_at_ms = None;
    }
    if at.step != ASK_STEP {
        duty.retry_at_ms = None;
    }
    duty.state = at.state;
    duty.next_actor = at.actor;
    duty.step = at.step.to_string();
    // A step waiting for the budget keeps saying so.
    if !(at.step == ASK_STEP && duty.result.as_deref() == Some(BUDGET_WAIT)) || blocked {
        duty.result = at.result.or_else(|| blocked.then(|| GAVE_UP.to_string()));
    }
    duty.anchor.keys = detail.members.keys();
    duty.observed_at_ms = now_ms;
    duty.set_detail(&detail);
}

/// The line of a batch whose message could not be written.
const GAVE_UP: &str = "doppel could not write this up; the project's settings list it.";

/// The developer holds it until something new joins it.
pub fn hold(duty: &mut Duty) {
    let mut detail = BatchDetail::of(duty);
    detail.held = detail.members.ids().into_iter().map(|(id, _)| id).collect();
    duty.set_detail(&detail);
    duty.state = DutyState::Waiting;
    duty.next_actor = Actor::Outside;
    duty.step = STEP_HELD.to_string();
    duty.retry_at_ms = None;
    duty.result = Some(HELD.to_string());
}

// ---- the developer's clicks ----------------------------------------------------

/// The ⋯ entries of a live batch duty: a fix and an investigation while
/// alerts wait for one, which packages that fix updates when there are
/// several, and Hold.
#[must_use]
pub fn actions(duty: &Duty) -> Vec<&'static str> {
    if !duty.state.is_live() {
        return Vec::new();
    }
    let mut actions = Vec::new();
    let detail = BatchDetail::of(duty);
    if !detail.to_fix().is_empty() {
        actions.extend([ACTION_FIX, ACTION_INVESTIGATE]);
    }
    if detail.members.fix.len() > 1 {
        actions.push(ACTION_CHOOSE);
    }
    if duty.step != STEP_HELD {
        actions.push(ACTION_HOLD);
    }
    actions
}

/// Whether the batch has alerts one fix can update.
#[must_use]
pub fn wants_fix(duty: &Duty) -> bool {
    is_batch(duty)
        && duty.state.is_live()
        && duty.step != STEP_HELD
        && !BatchDetail::of(duty).to_fix().is_empty()
}

/// One package a fix of the batch would update, for the developer to leave
/// out or take back in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixChoice {
    pub package: String,
    /// The fixed version it moves to.
    pub to: String,
    /// `critical` or `high`.
    pub severity: String,
    pub left_out: bool,
}

/// What a fix of the batch would update, package by package; empty unless
/// there is a choice (two packages or more).
#[must_use]
pub fn fix_choices(duty: &Duty) -> Vec<FixChoice> {
    if !is_batch(duty) || !duty.state.is_live() {
        return Vec::new();
    }
    let detail = BatchDetail::of(duty);
    if detail.members.fix.len() < 2 {
        return Vec::new();
    }
    detail
        .members
        .fix
        .iter()
        .map(|a| FixChoice {
            package: a.package.clone(),
            to: a.patched.clone(),
            severity: a.severity.clone(),
            left_out: detail.left_out.contains(&a.package),
        })
        .collect()
}

/// The developer leaves `package` out of the fix, or takes it back in.
/// Returns whether it is left out now; `None` when the batch has no such
/// package to fix.
pub fn choose(duty: &mut Duty, package: &str) -> Option<bool> {
    let mut detail = BatchDetail::of(duty);
    if !detail.members.fix.iter().any(|a| a.package == package) {
        return None;
    }
    let was_out = detail.left_out.iter().any(|p| p == package);
    if was_out {
        detail.left_out.retain(|p| p != package);
    } else {
        detail.left_out.push(package.to_string());
    }
    duty.set_detail(&detail);
    Some(!was_out)
}

/// The card its Fix works on: every alert with a fixed version and no pull
/// request, in one pull request against `input.default_branch`.
pub(in super::super) fn card(duty: &Duty, input: &CardInput) -> Result<Card, &'static str> {
    let fix = BatchDetail::of(duty).to_fix();
    if fix.is_empty() {
        return Err("There is no alert here a fix can update.");
    }
    let mut prompt = String::from(
        "These open security alerts have a fixed version and no pull request that updates \
         them:\n",
    );
    for alert in &fix {
        let _ = writeln!(
            prompt,
            "- {}: {}{}, fixed in {}",
            alert.severity,
            alert.package,
            if alert.ghsa.is_empty() {
                String::new()
            } else {
                format!(" ({})", alert.ghsa.join(", "))
            },
            alert.patched
        );
    }
    let _ = write!(
        prompt,
        "Update each package to its fixed version or later: a direct dependency in its manifest, \
         a transitive one through the lockfile or an override. Make the project build and pass \
         its checks, commit, and open one pull request against {}. If a package cannot move \
         without breaking the project, leave it as it is and say why in the pull request's \
         description.",
        input.default_branch
    );
    let title = match fix.as_slice() {
        [one] => format!("Update {} to {}", one.package, one.patched),
        many => format!("Update {} packages past their security alerts", many.len()),
    };
    let names: Vec<String> = fix.iter().map(alert_name).collect();
    let mut evidence: Vec<String> = fix
        .iter()
        .flat_map(|a| a.ghsa.iter().cloned())
        .take(3)
        .collect();
    if evidence.is_empty() {
        evidence.push(duty.subject.clone());
    }
    let mut sources = vec![duty.subject.clone()];
    sources.extend(
        fix.iter()
            .flat_map(|a| a.numbers.iter().copied().map(alert_key)),
    );
    Ok(Card {
        title: clip(&title, 100),
        why: format!(
            "Critical or high security alerts with a fixed version and no pull request that \
             updates them: {}.",
            listed(&names)
        ),
        evidence,
        prompt,
        watch: WATCH_SECURITY_ALERTS,
        sources,
        per_duty: true,
        ..Card::default()
    })
}

#[cfg(test)]
mod tests;
