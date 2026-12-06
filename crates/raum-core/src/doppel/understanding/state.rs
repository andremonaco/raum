//! What doppel can see of each stage right now (plan 25 §3.9): computed
//! from the watches, the inventory and the checks, never stored. Code
//! writes every word; nothing here reads a model's output.

use super::{
    Entry, LOOKUPS, LifeStage, PartRef, STATUS_CHECKS, Understanding, part_label, status_check,
};
use crate::doppel::knowledge::{Probe, ProbeStatus};
use crate::doppel::model::{FactState, Ledger};
use crate::doppel::origin::Origin;
use crate::doppel::situation::{DAY_MS, RELEASE_ID, clip, day_label};
use crate::doppel::sources::{SourceStatus, SourceView};
use crate::doppel::{
    WATCH_AUDIT, WATCH_CI, WATCH_DEPENDABOT_PRS, WATCH_DEPENDENCIES, WATCH_DEPLOYMENTS,
    WATCH_ISSUES, WATCH_PULL_REQUESTS, WATCH_SECURITY_ALERTS, WATCH_SESSIONS,
};

/// "What is true right now" lines kept per stage.
pub const NOW_PER_STAGE: usize = 3;
/// The longest such line, in characters.
pub const NOW_CHARS: usize = 120;

/// Whether doppel can see something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SightStatus {
    /// It is read now.
    Allowed,
    /// Asked, not answered yet.
    Waiting,
    /// It cannot be read, and why.
    NotPossible { why: String },
    /// Nobody knows how it could be.
    Unknown,
}

impl SightStatus {
    fn not_possible(why: impl Into<String>) -> Self {
        Self::NotPossible { why: why.into() }
    }

    /// `allowed` | `waiting` | `not_possible` | `unknown`.
    pub fn key(&self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Waiting => "waiting",
            Self::NotPossible { .. } => "not_possible",
            Self::Unknown => "unknown",
        }
    }

    pub fn why(&self) -> Option<&str> {
        match self {
            Self::NotPossible { why } => Some(why),
            _ => None,
        }
    }
}

/// One thing doppel looks at for a stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sight {
    /// The owner's words ("new issues").
    pub what: String,
    pub status: SightStatus,
    /// The entry id of the part it is about.
    pub part: Option<String>,
}

impl Sight {
    /// "label (why)" for what doppel cannot see; `None` for what it can or
    /// is waiting to.
    pub fn not_seen_label(&self) -> Option<String> {
        match &self.status {
            SightStatus::NotPossible { why } => Some(format!("{} ({why})", self.what)),
            SightStatus::Unknown => Some(self.what.clone()),
            SightStatus::Allowed | SightStatus::Waiting => None,
        }
    }
}

/// One line of what is true right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowLine {
    pub text: String,
    /// Something is failing or open that should not be.
    pub failure: bool,
}

impl NowLine {
    fn ok(text: String) -> Self {
        Self {
            text: clip(&text, NOW_CHARS),
            failure: false,
        }
    }

    fn failing(text: String) -> Self {
        Self {
            text: clip(&text, NOW_CHARS),
            failure: true,
        }
    }
}

/// One stage: what is true right now and how doppel sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageSight {
    pub stage: LifeStage,
    /// At most [`NOW_PER_STAGE`], failures first.
    pub now: Vec<NowLine>,
    pub sights: Vec<Sight>,
}

/// What a log reader (plan 60's P6.10) can see of a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperateSight {
    pub what: String,
    pub status: SightStatus,
}

/// Everything [`stage_sights`] reads.
pub struct SightInput<'a> {
    /// Facts, blind watches, when each was checked, the probes, the
    /// situation and the model.
    pub ledger: &'a Ledger,
    /// [`crate::doppel::sources::source_views`], muted only by what the
    /// developer switched off.
    pub sources: &'a [SourceView],
    /// `observe = "off"` for the project.
    pub observe_off: bool,
    /// What a log reader sees of a part: plan 60's
    /// `duty::operate::operate_sight` (P6.10); [`no_log_reader`] in tests.
    pub operate: &'a dyn Fn(&PartRef<'_>) -> Option<OperateSight>,
    pub now_ms: u64,
    pub offset_min: i32,
}

impl std::fmt::Debug for SightInput<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SightInput")
            .field("observe_off", &self.observe_off)
            .field("now_ms", &self.now_ms)
            .field("offset_min", &self.offset_min)
            .finish_non_exhaustive()
    }
}

/// Until plan 60's log reader: a part of how it is watched cannot be read
/// yet; a part of where it runs is seen through its status check alone.
pub fn no_log_reader(part: &PartRef<'_>) -> Option<OperateSight> {
    (part.stage == LifeStage::Observe).then(|| OperateSight {
        what: label_of(part),
        status: SightStatus::not_possible(format!(
            "reading errors from {} is not supported yet",
            super::find_provider(part.provider).map_or(part.provider, |p| p.label)
        )),
    })
}

/// What doppel cannot see of where the project runs and how it is
/// watched, "label (why)", for plan 60's explain prompt.
pub fn not_watched_lines(sights: &[StageSight]) -> Vec<String> {
    sights
        .iter()
        .filter(|s| s.stage.is_operate())
        .flat_map(|s| &s.sights)
        .filter_map(Sight::not_seen_label)
        .collect()
}

/// "Azure App Service `web`" for a part reference.
fn label_of(part: &PartRef<'_>) -> String {
    part_label(&super::Part {
        provider: part.provider.to_string(),
        name: part.name.to_string(),
        ..super::Part::default()
    })
}

/// Every stage, in order: what is true right now and what doppel can see.
pub fn stage_sights(input: &SightInput<'_>) -> Vec<StageSight> {
    LifeStage::ALL
        .into_iter()
        .map(|stage| StageSight {
            stage,
            now: now_lines(input, stage),
            sights: sights(input, stage),
        })
        .collect()
}

fn sights(input: &SightInput<'_>, stage: LifeStage) -> Vec<Sight> {
    let model = &input.ledger.understanding;
    let watch = |id: &str, what: &str| watch_sight(input, id, what);
    match stage {
        LifeStage::Product => vec![watch(WATCH_ISSUES, "new issues")],
        LifeStage::Stack => Vec::new(),
        LifeStage::Build => {
            let has_ci = model
                .entries
                .iter()
                .any(|e| e.stage == LifeStage::Workflow && e.slot == "ci" && !e.absent);
            vec![Sight {
                what: "whether it builds and its tests pass".into(),
                status: if has_ci {
                    SightStatus::not_possible("doppel never builds or runs tests; CI shows it")
                } else {
                    SightStatus::Unknown
                },
                part: None,
            }]
        }
        LifeStage::Workflow => vec![
            watch(WATCH_PULL_REQUESTS, "pull requests waiting on you"),
            watch(WATCH_CI, "CI on the default branch"),
            watch(WATCH_SESSIONS, "loose ends from sessions"),
        ],
        LifeStage::Release => {
            let blind = input.ledger.situation.inventory.blind.get("releases");
            vec![Sight {
                what: "releases".into(),
                status: blind.map_or(SightStatus::Allowed, SightStatus::not_possible),
                part: None,
            }]
        }
        LifeStage::Deploy => {
            let mut out = vec![watch(WATCH_DEPLOYMENTS, "deployments recorded on GitHub")];
            for part in model.parts() {
                if part.stage != LifeStage::Deploy {
                    continue;
                }
                let Some(entry) = model.entry(part.id).filter(|e| e.slot == "targets") else {
                    continue;
                };
                out.push(Sight {
                    what: label_of(&part),
                    status: check_status(input, entry),
                    part: Some(part.id.to_string()),
                });
                if let Some(seen) = (input.operate)(&part) {
                    out.push(Sight {
                        what: seen.what,
                        status: seen.status,
                        part: Some(part.id.to_string()),
                    });
                }
            }
            out
        }
        LifeStage::Observe => {
            let mut out = Vec::new();
            for part in model.parts() {
                if part.stage != LifeStage::Observe {
                    continue;
                }
                if let Some(seen) = (input.operate)(&part) {
                    out.push(Sight {
                        what: seen.what,
                        status: seen.status,
                        part: Some(part.id.to_string()),
                    });
                }
            }
            let said_none = model
                .entries
                .iter()
                .any(|e| e.stage == LifeStage::Observe && e.absent);
            if out.is_empty() && !said_none {
                out.push(Sight {
                    what: "how it is monitored".into(),
                    status: SightStatus::Unknown,
                    part: None,
                });
            }
            out
        }
        LifeStage::Dependencies => vec![
            watch(WATCH_DEPENDABOT_PRS, "Dependabot pull requests"),
            watch(WATCH_AUDIT, "dependency audits"),
            watch(WATCH_DEPENDENCIES, "dependency research"),
        ],
        LifeStage::Security => vec![watch(WATCH_SECURITY_ALERTS, "security alerts")],
    }
}

/// A watch's sight: active and answering, blind with its reason, or off.
fn watch_sight(input: &SightInput<'_>, id: &str, what: &str) -> Sight {
    let status = match input.sources.iter().find(|s| s.id == id).map(|s| s.status) {
        Some(SourceStatus::Muted | SourceStatus::Off) => {
            SightStatus::not_possible("you switched it off")
        }
        Some(SourceStatus::Denied) => SightStatus::not_possible("you said no"),
        Some(SourceStatus::NeedsConsent) => SightStatus::Waiting,
        Some(SourceStatus::Refused) => {
            SightStatus::not_possible("it did not pass the read-only test")
        }
        Some(SourceStatus::Active) => match input.ledger.blind.get(id) {
            Some(why) => SightStatus::not_possible(why.clone()),
            None => SightStatus::Allowed,
        },
        None => SightStatus::Unknown,
    };
    Sight {
        what: what.to_string(),
        status,
        part: None,
    }
}

/// Whether the status check of a part runs, waits for an answer, or why
/// it cannot (plan 25 §3.9, in that order).
fn check_status(input: &SightInput<'_>, entry: &Entry) -> SightStatus {
    let ledger = input.ledger;
    let model = &ledger.understanding;
    let probes: Vec<&Probe> = ledger
        .knowledge
        .probes
        .iter()
        .filter(|p| p.part.as_deref() == Some(entry.id.as_str()))
        .collect();
    let lookups: Vec<&super::Lookup> = model
        .lookups
        .iter()
        .filter(|l| l.part == entry.id)
        .collect();
    if probes
        .iter()
        .any(|p| p.status == ProbeStatus::Allowed && p.paused.is_none())
        || lookups.iter().any(|l| l.due())
    {
        return SightStatus::Allowed;
    }
    let asked = model
        .question
        .as_ref()
        .is_some_and(|q| q.items.iter().any(|i| i.part == entry.id && !i.left_out));
    if asked
        || probes
            .iter()
            .any(|p| p.status == ProbeStatus::Proposed && p.paused.is_none())
    {
        return SightStatus::Waiting;
    }
    if input.observe_off {
        return SightStatus::not_possible("checks are switched off for this project");
    }
    let Some(part) = entry.part.as_ref() else {
        return SightStatus::Unknown;
    };
    let Some(check) = STATUS_CHECKS.iter().find(|c| c.provider == part.provider) else {
        return SightStatus::not_possible(format!(
            "I do not know how to check {} yet",
            part_label(part)
        ));
    };
    for key in check.needs {
        let found_by_lookup = LOOKUPS
            .iter()
            .any(|r| r.key == *key && r.providers.contains(&part.provider.as_str()));
        if !part.scope.contains_key(*key) && !found_by_lookup {
            return SightStatus::not_possible(format!(
                "I need its {}, and the files do not say it",
                key.replace('_', " ")
            ));
        }
    }
    if probes.iter().any(|p| p.status == ProbeStatus::Denied) || lookups.iter().any(|l| l.denied())
    {
        return SightStatus::not_possible("you said no");
    }
    if !entry.part_verified() {
        return SightStatus::not_possible("it is only named in a chat");
    }
    if let Some(why) = probes.iter().find_map(|p| p.paused.as_deref()) {
        return SightStatus::not_possible(why);
    }
    if let Some(why) = lookups.iter().find_map(|l| l.failed.as_deref()) {
        // "I could not find its resource group (the lookup failed)" reads
        // inside parentheses without nesting them.
        return SightStatus::not_possible(why.replacen(" (", ": ", 1).trim_end_matches(')'));
    }
    if matches!(entry.origin, Origin::ModelFromOutsideText | Origin::Unknown) {
        return SightStatus::not_possible("nobody in the project named it");
    }
    if status_check(entry).is_some() || part.scope.keys().len() < check.needs.len() {
        // Built, or found by a lookup: asked in the next question.
        return SightStatus::Waiting;
    }
    SightStatus::not_possible("its name is not one I can put in a command")
}

/// What is true right now for `stage`, from the watches' facts, the
/// situation and the checks (plan 25 §3.9): at most [`NOW_PER_STAGE`],
/// failures first.
fn now_lines(input: &SightInput<'_>, stage: LifeStage) -> Vec<NowLine> {
    let ledger = input.ledger;
    let day = |ms: u64| day_label(ms, input.now_ms, input.offset_min);
    let facts = |watch: &str| {
        let prefix = format!("{watch}:");
        ledger
            .facts
            .iter()
            .filter_map(|(key, fact)| Some((key.strip_prefix(&prefix)?.to_string(), fact)))
            .collect::<Vec<(String, &FactState)>>()
    };
    let mut out = Vec::new();
    match stage {
        LifeStage::Product => {
            if let Some((_, fact)) = facts(WATCH_ISSUES).into_iter().find(|(k, _)| k == "open")
                && let Some(n) = leading_count(&fact.summary)
            {
                out.push(NowLine::ok(counted(&n, "issue is open", "issues are open")));
            }
        }
        LifeStage::Workflow => {
            let failing = facts(WATCH_CI);
            for (workflow, fact) in &failing {
                out.push(NowLine::failing(format!(
                    "CI `{workflow}` has failed since {}",
                    day(since(fact))
                )));
            }
            let checked = ledger.checked_at_ms.get(WATCH_CI).copied().unwrap_or(0);
            if failing.is_empty()
                && checked > 0
                && input.now_ms.saturating_sub(checked) < DAY_MS
                && !ledger.blind.contains_key(WATCH_CI)
            {
                out.push(NowLine::ok("CI on the default branch passes".into()));
            }
            let reviews = facts(WATCH_PULL_REQUESTS)
                .iter()
                .filter(|(k, _)| k.starts_with("review:"))
                .count();
            if reviews > 0 {
                out.push(NowLine::ok(counted(
                    &reviews.to_string(),
                    "pull request waits for your review",
                    "pull requests wait for your review",
                )));
            }
        }
        LifeStage::Release => {
            if let Some(release) = ledger.situation.commitment(RELEASE_ID)
                && release.at_ms > 0
            {
                out.push(NowLine::ok(format!(
                    "last release {} on {}",
                    release.subject,
                    day(release.at_ms)
                )));
            }
        }
        LifeStage::Deploy => {
            let failed = facts(WATCH_DEPLOYMENTS);
            for (environment, fact) in &failed {
                out.push(NowLine::failing(format!(
                    "the latest deployment to `{environment}` failed on {}",
                    day(since(fact))
                )));
            }
            for service in &ledger.situation.commitments {
                // Only a deployment code saw, not a service the owner named.
                if !service.observed_service()
                    || service.at_ms == 0
                    || failed.iter().any(|(env, _)| *env == service.subject)
                {
                    continue;
                }
                out.push(NowLine::ok(format!(
                    "last deployed to `{}` on {}",
                    service.subject,
                    day(service.at_ms)
                )));
            }
            out.extend(failing_checks(input, |stage| {
                stage != Some(LifeStage::Observe)
            }));
        }
        LifeStage::Observe => {
            out.extend(failing_checks(input, |stage| {
                stage == Some(LifeStage::Observe)
            }));
        }
        LifeStage::Dependencies => {
            if let Some((_, fact)) = facts(WATCH_DEPENDABOT_PRS)
                .into_iter()
                .find(|(k, _)| k == "open")
                && let Some(n) = leading_count(&fact.summary)
            {
                out.push(NowLine::ok(counted(
                    &n,
                    "dependency update waits",
                    "dependency updates wait",
                )));
            }
            if let Some(first) = facts(WATCH_AUDIT).iter().map(|(_, f)| since(f)).min() {
                out.push(NowLine::failing(format!(
                    "an audit reports a problem since {}",
                    day(first)
                )));
            }
        }
        LifeStage::Security => {
            let alerts = facts(WATCH_SECURITY_ALERTS);
            let lower: usize = alerts
                .iter()
                .filter(|(k, _)| k == "lower")
                .filter_map(|(_, f)| leading_count(&f.summary)?.parse::<usize>().ok())
                .sum();
            let n = alerts.iter().filter(|(k, _)| k != "lower").count() + lower;
            if n > 0 {
                out.push(NowLine::failing(counted(
                    &n.to_string(),
                    "security alert is open",
                    "security alerts are open",
                )));
            }
        }
        LifeStage::Stack | LifeStage::Build => {}
    }
    // Failures first, otherwise in the order above.
    out.sort_by_key(|l| !l.failure);
    out.truncate(NOW_PER_STAGE);
    out
}

/// Allowed checks whose last run failed, for the stage `keep` accepts
/// (by the stage of the part they were built from; `None` without one).
fn failing_checks(
    input: &SightInput<'_>,
    keep: impl Fn(Option<LifeStage>) -> bool,
) -> Vec<NowLine> {
    let model = &input.ledger.understanding;
    input
        .ledger
        .knowledge
        .probes
        .iter()
        .filter(|p| {
            p.status == ProbeStatus::Allowed
                && p.paused.is_none()
                && p.last_run_ms > 0
                && p.last_exit != Some(0)
        })
        .filter(|p| {
            keep(
                p.part
                    .as_deref()
                    .and_then(|id| model.entry(id))
                    .map(|e| e.stage),
            )
        })
        .map(|p| {
            NowLine::failing(format!(
                "`{}` reported a problem on {}",
                p.command,
                day_label(p.last_run_ms, input.now_ms, input.offset_min)
            ))
        })
        .collect()
}

/// When a fact has been the case: the source's date, else first seen.
fn since(fact: &FactState) -> u64 {
    if fact.since_ms > 0 {
        fact.since_ms
    } else {
        fact.first_seen_ms
    }
}

/// The count a watch's summary starts with ("12", "50 or more"), up to the
/// first word that is not part of it.
fn leading_count(summary: &str) -> Option<String> {
    let mut words = summary.split_whitespace();
    let first = words.next()?;
    if !first.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let rest: Vec<&str> = words.take(2).collect();
    Some(if rest == ["or", "more"] {
        format!("{first} or more")
    } else {
        first.to_string()
    })
}

/// "1 issue is open", "3 issues are open".
fn counted(n: &str, one: &str, many: &str) -> String {
    if n == "1" {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

impl Understanding {
    /// Every sight across `sights` doppel can read now, in stage order.
    pub fn can_see(sights: &[StageSight]) -> Vec<&Sight> {
        sights
            .iter()
            .flat_map(|s| &s.sights)
            .filter(|s| s.status == SightStatus::Allowed)
            .collect()
    }
}

#[cfg(test)]
mod tests;
