//! The duty engine: what one beat's answers say per subject, which duties a
//! beat steps, and what stepping them did. Store-aware and otherwise pure:
//! no other I/O and no clock (the beat's time comes in [`Seen`]). The
//! beat's reads (`git`, `gh`) are made in `src-tauri` from [`Reads`] and
//! handed back in [`Seen`].

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Actor, Duty, DutyKind, DutyState, Evidence, EvidenceSource, GIVE_UP_MS,
    MAX_DUTY_STEPS_PER_BEAT, POLL_MS, Revision, Step, Tell, backoff_ms, decision, fix, tell,
    verify, work,
};
use crate::doppel::model::Ledger;
use crate::doppel::store::{DoppelStore, DutyFilter};
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// What the duties stepped this beat need read, beyond the watches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reads {
    /// Branches whose workflow runs are listed.
    pub branches: BTreeSet<String>,
    /// Worktrees whose revision is read.
    pub worktrees: BTreeSet<String>,
    /// Commits whose workflow files are read (verify rows in step `ci`).
    pub workflow_heads: BTreeSet<String>,
    /// The default branch and its runs.
    pub default_branch: bool,
    pub deployments: bool,
    /// Pull requests whose merge commit is asked for.
    pub merge_commits: BTreeSet<u64>,
}

impl Reads {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One read's answer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Look<T> {
    /// Not read this beat.
    #[default]
    NotAsked,
    Seen(T),
    /// Could not be read, and why.
    Blind(String),
    /// It no longer exists (a removed worktree).
    Gone,
}

/// One workflow run, as `gh run list` reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CiRun {
    pub workflow: String,
    pub head_sha: String,
    pub status: String,
    pub conclusion: String,
    pub url: String,
    pub event: String,
}

/// The newest deployment of one environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Deployed {
    pub environment: String,
    pub sha: String,
    pub ref_name: String,
    pub state: String,
    pub url: String,
}

/// What one watch answered this beat (`src-tauri` builds it from the beat's
/// watch report).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WatchAnswer {
    pub watch: String,
    /// It ran and returned everything it covers: a key of this watch it did
    /// not report is not the case.
    pub complete: bool,
    /// The keys it could judge when it saw only part of what it covers.
    pub judged: Vec<String>,
    /// Every key it reported.
    pub failing: Vec<String>,
}

/// One subject's answer this beat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub at_ms: u64,
    pub failing: bool,
}

/// Per subject, only where this beat's answer covered it. Failing: every
/// key a watch reported, and every probe that ran and did not exit 0.
/// Passing: a `wanted` key that no watch reported, whose watch (the key's
/// prefix) answered completely or judged that key; and every probe that ran
/// and exited 0. A watch that was blind, capped or not polled says nothing
/// about what it did not report.
#[must_use]
pub fn outcomes(
    answers: &[WatchAnswer],
    probes: &[(String, Option<i32>)],
    wanted: &BTreeSet<String>,
    now_ms: u64,
) -> BTreeMap<String, Outcome> {
    let mut out = BTreeMap::new();
    let failing = |at_ms| Outcome {
        at_ms,
        failing: true,
    };
    let passing = |at_ms| Outcome {
        at_ms,
        failing: false,
    };
    for answer in answers {
        for key in &answer.failing {
            out.insert(key.clone(), failing(now_ms));
        }
    }
    for key in wanted {
        if out.contains_key(key) {
            continue;
        }
        let watch = watch_of(key);
        let covered = answers
            .iter()
            .any(|a| a.watch == watch && (a.complete || a.judged.iter().any(|j| j == key)));
        if covered {
            out.insert(key.clone(), passing(now_ms));
        }
    }
    for (probe, exit) in probes {
        let key = format!("{}:{probe}", crate::doppel::WATCH_OPERATIONS);
        let outcome = if *exit == Some(0) {
            passing(now_ms)
        } else {
            failing(now_ms)
        };
        out.insert(key, outcome);
    }
    out
}

/// The watch a fact key belongs to: its prefix.
#[must_use]
pub fn watch_of(key: &str) -> &str {
    key.split(':').next().unwrap_or_default()
}

/// The keys whose passing answer matters this beat: live conditions'
/// subjects and the reports other live duties wait to see gone.
#[must_use]
pub fn wanted(duties: &[Duty]) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for duty in duties.iter().filter(|d| d.state.is_live()) {
        if duty.kind == DutyKind::Condition {
            keys.insert(duty.subject.clone());
        } else {
            keys.extend(duty.anchor.keys.iter().cloned());
        }
    }
    keys
}

/// Everything a beat saw that a duty's step may read.
#[derive(Debug, Clone, Default)]
pub struct Seen {
    pub now_ms: u64,
    /// This beat's per-subject answers.
    pub outcomes: BTreeMap<String, Outcome>,
    /// Per branch, newest first.
    pub ci: BTreeMap<String, Look<Vec<CiRun>>>,
    pub default_branch: Option<String>,
    /// `(base, head)`: whether head includes base.
    pub contains: BTreeMap<(String, String), bool>,
    pub worktrees: BTreeMap<String, Look<Revision>>,
    /// Head → `(path, text)` of its `.github/workflows/*`.
    pub workflows: BTreeMap<String, Look<Vec<(String, String)>>>,
    /// Pull request number → merge commit, where the item lacked it.
    pub merge_commits: BTreeMap<u64, Option<String>>,
    /// The newest deployment per environment.
    pub deployments: Look<Vec<Deployed>>,
    /// The thread seqs of live decisions' messages that the developer
    /// answered (the app reads them from the thread's replies each beat).
    pub replied: BTreeSet<u64>,
    /// Subject → due date, from the situation's promises.
    pub due_for: BTreeMap<String, u64>,
}

/// Whether the engine steps duties of this kind. Conditions are synced on
/// their own (`condition::sync_conditions`), release recipes by their own
/// read (`understanding::recipe::step_duty`), and the work kinds, whose syncs
/// run after the engine and whose model step only the picker starts
/// ([`super::work`]); a kind this build does not know is never touched.
fn stepped(kind: DutyKind) -> bool {
    !matches!(
        kind,
        DutyKind::Condition | DutyKind::Recipe | DutyKind::Other
    ) && work::spec(kind).is_none()
}

/// The live duties this beat steps, at most [`MAX_DUTY_STEPS_PER_BEAT`]:
/// first those an answer arrived for now (an `anchor.keys` entry in
/// `outcomes`), whatever their next poll; then those whose next poll is
/// unset or due — unset first, then the earliest, then the one changed
/// longest ago. [`reads`] and [`advance`] use it, so both see the same rows.
#[must_use]
pub fn due_now(
    store: &DoppelStore,
    slug: &str,
    outcomes: &BTreeMap<String, Outcome>,
    now_ms: u64,
) -> Vec<Duty> {
    pick_due(store.duties(slug, DutyFilter::Live), outcomes, now_ms)
}

fn pick_due(duties: Vec<Duty>, outcomes: &BTreeMap<String, Outcome>, now_ms: u64) -> Vec<Duty> {
    let (mut answered, rest): (Vec<Duty>, Vec<Duty>) = duties
        .into_iter()
        .filter(|d| d.state.is_live() && stepped(d.kind))
        .partition(|d| d.anchor.keys.iter().any(|k| outcomes.contains_key(k)));
    answered.sort_by(|a, b| a.updated_at_ms.cmp(&b.updated_at_ms).then(a.id.cmp(&b.id)));
    let mut due: Vec<Duty> = rest
        .into_iter()
        .filter(|d| d.retry_at_ms.is_none_or(|t| t <= now_ms))
        .collect();
    due.sort_by(|a, b| {
        a.retry_at_ms
            .is_some()
            .cmp(&b.retry_at_ms.is_some())
            .then(a.retry_at_ms.cmp(&b.retry_at_ms))
            .then(a.updated_at_ms.cmp(&b.updated_at_ms))
            .then(a.id.cmp(&b.id))
    });
    answered.extend(due);
    answered.truncate(MAX_DUTY_STEPS_PER_BEAT);
    answered
}

/// What the duties stepped this beat need read.
#[must_use]
pub fn reads(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    outcomes: &BTreeMap<String, Outcome>,
    now_ms: u64,
) -> Reads {
    let mut reads = Reads::default();
    for duty in due_now(store, slug, outcomes, now_ms) {
        match duty.kind {
            DutyKind::Verify => verify::reads(&duty, &mut reads),
            DutyKind::Fix => fix::reads(&duty, ledger, &mut reads),
            DutyKind::Decision
            | DutyKind::Condition
            | DutyKind::Recipe
            | DutyKind::Respond
            | DutyKind::Maintain
            | DutyKind::Tidy
            | DutyKind::Evolve
            | DutyKind::Operate
            | DutyKind::Publish
            | DutyKind::Other => {}
        }
    }
    reads
}

/// `(base, head)` pairs whose ancestry the verify and fix duties need, once
/// the beat's runs and deployments are in.
#[must_use]
pub fn pairs_to_check(store: &DoppelStore, slug: &str, seen: &Seen) -> Vec<(String, String)> {
    let duties = store.duties(slug, DutyFilter::All);
    let receipts = verify::receipts(&duties);
    let mut pairs: Vec<(String, String)> = duties
        .iter()
        .filter(|d| d.state.is_live())
        .flat_map(|d| match d.kind {
            DutyKind::Verify => verify::pairs(d, &seen.ci, &receipts),
            DutyKind::Fix => fix::pairs(d, seen),
            DutyKind::Condition
            | DutyKind::Decision
            | DutyKind::Recipe
            | DutyKind::Respond
            | DutyKind::Maintain
            | DutyKind::Tidy
            | DutyKind::Evolve
            | DutyKind::Operate
            | DutyKind::Publish
            | DutyKind::Other => Vec::new(),
        })
        .collect();
    pairs.sort();
    pairs.dedup();
    pairs
}

/// Step the duties due now with what the beat saw, write what changed, and
/// return what the developer must be told. Before stepping, a live duty
/// without a date takes the one the situation holds for its subject.
/// Afterwards every live duty that came within its due horizon tells once.
///
/// - [`Step::Stay`]: looked at again after [`POLL_MS`].
/// - [`Step::Blind`]: tried again after a backoff; once the step has gone
///   [`GIVE_UP_MS`] without a result it is blocked on the developer, never
///   done.
/// - [`Step::To`]: written as it is; a next poll in the past becomes
///   [`POLL_MS`] from now, so no row takes every beat.
pub fn advance(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    seen: &Seen,
) -> Result<Vec<Tell>, StoreError> {
    let all = store.duties(slug, DutyFilter::All);
    let receipts = verify::receipts(&all);
    let held = fix::held(&all);
    advance_with(store, slug, ledger, seen, &|duty, ledger, seen| {
        step_kind(duty, ledger, seen, &receipts, &held)
    })
}

/// `receipts`: the settled verify duties a session's own words closed
/// ([`verify::receipts`]); `held`: the items whose push waits for the
/// developer ([`fix::held`]).
fn step_kind(
    duty: &Duty,
    ledger: &Ledger,
    seen: &Seen,
    receipts: &[Duty],
    held: &BTreeSet<String>,
) -> Step {
    match duty.kind {
        DutyKind::Verify => verify::step(duty, ledger, seen, receipts),
        DutyKind::Fix => fix::step(duty, ledger, seen, held),
        DutyKind::Decision => decision::step(duty, ledger, seen),
        DutyKind::Publish => super::publish::step(duty, ledger, seen),
        DutyKind::Condition
        | DutyKind::Recipe
        | DutyKind::Respond
        | DutyKind::Maintain
        | DutyKind::Tidy
        | DutyKind::Evolve
        | DutyKind::Operate
        | DutyKind::Other => Step::Stay,
    }
}

/// [`advance`] with the step given, so the engine is tested apart from the
/// kinds.
pub(crate) fn advance_with(
    store: &DoppelStore,
    slug: &str,
    ledger: &Ledger,
    seen: &Seen,
    step: &dyn Fn(&Duty, &Ledger, &Seen) -> Step,
) -> Result<Vec<Tell>, StoreError> {
    let now = seen.now_ms;
    if !seen.due_for.is_empty() {
        for duty in store.duties(slug, DutyFilter::Live) {
            let Some(&due) = seen.due_for.get(&duty.subject) else {
                continue;
            };
            if duty.due_ms.is_none() {
                store.update_duty(slug, &duty.id, now, |d| {
                    let unset = d.due_ms.is_none();
                    if unset {
                        d.due_ms = Some(due);
                    }
                    unset
                })?;
            }
        }
    }

    let mut tells = Vec::new();
    for before in due_now(store, slug, &seen.outcomes, now) {
        let after = match step(&before, ledger, seen) {
            Step::Stay => store.update_duty(slug, &before.id, now, |d| {
                d.retry_at_ms = Some(now + POLL_MS);
                true
            })?,
            Step::Blind(why) => {
                let why = why.trim().trim_end_matches('.').to_string();
                store.update_duty(slug, &before.id, now, |d| {
                    d.attempts = d.attempts.saturating_add(1);
                    d.retry_at_ms = Some(now + backoff_ms(d.attempts));
                    let gave_up = now.saturating_sub(d.step_since_ms) >= GIVE_UP_MS;
                    if gave_up && d.state != DutyState::Blocked {
                        d.state = DutyState::Blocked;
                        d.next_actor = Actor::Developer;
                        d.result = Some(format!("doppel could not see a result: {why}."));
                        d.evidence.push(Evidence {
                            source: EvidenceSource::Code,
                            at_ms: now,
                            text: format!("could not see: {why}"),
                            ..Evidence::default()
                        });
                    }
                    true
                })?
            }
            Step::To(next) => store.update_duty(slug, &before.id, now, |d| {
                *d = (*next).clone();
                if d.retry_at_ms.is_none_or(|t| t <= now) {
                    d.retry_at_ms = Some(now + POLL_MS);
                }
                true
            })?,
        };
        if let Some(after) = after
            && let Some(told) = tell(Some(&before), &after, now)
        {
            if told.urgent {
                mark_notified(store, slug, &after.id, now)?;
            }
            tells.push(told);
        }
    }

    for duty in store.duties(slug, DutyFilter::Live) {
        if tells.iter().any(|t| t.duty_id == duty.id) {
            continue;
        }
        if let Some(told) = tell(Some(&duty), &duty, now)
            && told.urgent
        {
            mark_notified(store, slug, &duty.id, now)?;
            tells.push(told);
        }
    }
    Ok(tells)
}

fn mark_notified(store: &DoppelStore, slug: &str, id: &str, now: u64) -> Result<(), StoreError> {
    store.update_duty(slug, id, now, |d| {
        let first = d.notified_at_ms.is_none();
        if first {
            d.notified_at_ms = Some(now);
        }
        first
    })?;
    Ok(())
}
