//! The picker's own work as shared attempts (`delegation.rs`): the look it
//! starts (`DoppelService::run_look` for `Trigger::Elective`) and a duty's
//! paid step (`duties::work::run_step` for the picker's selection). Other
//! looks, a step the developer clicked, and an investigation (claimed by
//! `claim_research`, which a workflow's Investigate goes through too) are
//! not claimed here.
//!
//! **One pick, one turn.** A pick's key is the picker's request
//! ([`picker_request`]) in the turn its subject and action are in: after
//! the last attempt of them whose turn is over, one whose result was there
//! or that failed for a reason of its own ([`look_request`],
//! [`step_request`]). A step's turn also starts again when its duty comes
//! back to doppel (`Duty::actor_since_ms`). The same pick asked for twice
//! gets one attempt; the pick after a finished one is new work. A run a
//! quit or a crash cut off ([`CUT_OFF`]) leaves its turn open: picked
//! again, it is the same work, which waits out `RETRY_AFTER_FAILURE_MS`
//! and, cut off `MAX_AUTO_FAILURES` times, waits for the owner
//! (`claim_rule`). The step gate reads that before the picker chooses
//! ([`step_turn`]). The look gate cannot, so a look whose claim is refused
//! or shared notes its pick, as a look that failed does, and the picker
//! passes it over for its cooldown ([`claim_look`]).
//!
//! **Checked right before it runs.** The claim is reserved and launched
//! right before the run, with what is read then ([`launch_grant`]): doppel
//! on, the project not paused, the day's budget not spent; for a step also
//! its watch on, and on the stronger agent its stage still investigating
//! on its own. Nothing else of the project at work ([`project_overlap`]): a
//! session of it working is followed; sessions that cannot be read, or a
//! look of the project running beside a step, are waited for. The pace and
//! the daily caps stay with the gates before it (`pick::look_gate` and
//! `DoppelService::plan` for a look, `work::step_gate` for a step).
//!
//! **Recovered by its run.** The attempt records the run's id, and the run
//! is recorded before the attempt is settled with its cost ([`settle`]).
//! After a restart `runtime::recover_attempts` adopts a run that was
//! recorded, with its cost, and fails one that was not
//! (`delegation::observe`); nothing is started again there.

use std::sync::PoisonError;

use raum_core::agent::AgentState;
use raum_core::config::{Autonomy, TrackedSession};
use raum_core::doppel::store::delegation::{
    Attempt, AttemptAction, AttemptKey, AttemptSource, AttemptState, ClaimRefusal, ClaimRule,
    Evidence, Grant, KeyHistory, Overlap, Provenance, Repository, ReserveRequest, SourceRef,
    claim_rule,
};
use raum_core::doppel::{DoppelStore, Duty, Selection};
use tracing::{info, warn};

use super::super::service::{DoppelService, RunSkip, now_ms, project_session_working};
use super::{
    CUT_OFF, Claim, Claimed, claim, duty_subject, joined_skip, picker_request, refusal_skip,
    repository_of, stop_skip,
};
use crate::state::AppHandleState;

#[cfg(test)]
mod tests;

// ---- turns ---------------------------------------------------------------------

/// An attempt that ended its turn: its result was there, or it failed for
/// a reason of its own. One a quit or a crash cut off did not.
fn closes_turn(attempt: &Attempt) -> bool {
    match attempt.state {
        AttemptState::Verified => true,
        AttemptState::Failed => attempt.note.as_deref() != Some(CUT_OFF),
        AttemptState::Reserved
        | AttemptState::Running
        | AttemptState::Uncertain
        | AttemptState::Cancelled => false,
    }
}

/// `revision` in the turn after the last of `rows` (one subject and
/// action, oldest first) that ended one.
fn turn_target(rows: &[Attempt], revision: &str) -> String {
    let prior = rows
        .iter()
        .rev()
        .find(|a| closes_turn(a))
        .map_or(0, |a| a.id);
    format!("{revision}/t{prior}")
}

/// The evidence the picker cites for `duty`'s step: its due date, else
/// when it opened (`Duty::candidate`, `select::rank_work`).
pub fn step_evidence(duty: &Duty) -> u64 {
    duty.due_ms.unwrap_or(duty.created_at_ms)
}

/// The target of the next pick of `duty`'s step, its subject's and
/// action's `rows` read: the evidence the picker cites, since when doppel
/// has the duty, in its turn.
fn step_target(rows: &[Attempt], duty: &Duty) -> String {
    let revision = format!("{}@{}", step_evidence(duty), duty.actor_since_ms);
    turn_target(rows, &revision)
}

/// The picker's request for its look `selection` in `slug`
/// ([`picker_request`]), in the turn its subject is in now.
pub fn look_request(
    store: &DoppelStore,
    slug: &str,
    repository: Repository,
    selection: &Selection,
) -> ReserveRequest {
    let mut request = picker_request(repository, selection);
    let rows = store.attempts_of(slug, &request.key.subject, request.key.action);
    request.key.target = turn_target(&rows, &request.key.target);
    request
}

/// The picker's request for the step of `duty` it chose (`selection`), in
/// the turn the step is in now: the same key [`step_turn`] reads.
pub fn step_request(
    store: &DoppelStore,
    slug: &str,
    repository: Repository,
    selection: &Selection,
    duty: &Duty,
) -> ReserveRequest {
    let mut request = picker_request(repository, selection);
    request.key.subject = duty_subject(&duty.id);
    request.key.action = AttemptAction::Step;
    let rows = store.attempts_of(slug, &request.key.subject, AttemptAction::Step);
    request.key.target = step_target(&rows, duty);
    request
}

/// Where the next pick of a duty's step stands with its claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// A claim may start it.
    Free,
    /// Not now, and nothing to write: this turn runs, or a run of it was
    /// cut off lately.
    Waits,
    /// Cut off too often: only the owner starts it again.
    Exhausted,
}

/// What a claim for the next pick of `duty`'s step would get now
/// (`claim_rule` on its key's rows), read without writing anything: the
/// step gate asks it before the picker chooses, so a turn that waits is
/// passed over and the walk goes on.
pub fn step_turn(store: &DoppelStore, slug: &str, duty: &Duty, now_ms: u64) -> Turn {
    let subject = duty_subject(&duty.id);
    let rows = store.attempts_of(slug, &subject, AttemptAction::Step);
    let target = step_target(&rows, duty);
    let history = KeyHistory::from_attempts(
        rows.iter().filter(|a| a.target == target),
        store.is_held(slug, &subject, AttemptAction::Step),
    );
    // The repository of its own rows: which checkout the step runs in is
    // read again when it launches.
    let request = ReserveRequest {
        repository: history
            .active
            .or(history.latest)
            .map(|a| a.repository.clone())
            .unwrap_or_default(),
        key: AttemptKey::new(subject, AttemptAction::Step, target),
        source: SourceRef {
            provenance: Provenance::Automatic,
            ..SourceRef::default()
        },
        explicit_retry: false,
    };
    match claim_rule(&history, &request, now_ms) {
        ClaimRule::Start | ClaimRule::Supersede(_) => Turn::Free,
        ClaimRule::Refuse(ClaimRefusal::RetryLimit) => Turn::Exhausted,
        ClaimRule::Join(_) | ClaimRule::Refuse(_) => Turn::Waits,
    }
}

// ---- the check right before it runs ----------------------------------------------

/// What is read right before picked work launches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LaunchNow {
    /// doppel is on for the project.
    pub enabled: bool,
    /// The project is paused, in its settings or in its ledger.
    pub paused: bool,
    /// The day's dollar budget is spent.
    pub budget_spent: bool,
    /// A step's watch is switched off.
    pub muted: bool,
    /// For a step on the stronger agent: whether its stage investigates on
    /// its own. `None` for a look or a cheap step.
    pub research: Option<Autonomy>,
}

/// What [`LaunchNow`] says to one source: doppel's own runs only where all
/// of it allows, and a stronger step whose stage now asks first waits for
/// the owner. Outside text carries nothing.
pub fn launch_grant(now: LaunchNow, source: &AttemptSource) -> Grant {
    if source.source.provenance == Provenance::Outside
        || !now.enabled
        || now.paused
        || now.budget_spent
        || now.muted
        || now.research == Some(Autonomy::Off)
    {
        Grant::Blocked
    } else if now.research == Some(Autonomy::Ask) {
        Grant::NeedsOwner
    } else {
        Grant::Allowed
    }
}

/// What else of the project is at work right before picked work launches:
/// a session of it working (`project_session_working`) is followed;
/// sessions that cannot be read, or a look of the project running beside a
/// step (`look_running`), are waited for.
pub fn project_overlap(
    sessions: Option<&[TrackedSession]>,
    slug: &str,
    state_for: impl Fn(&str) -> Option<AgentState>,
    look_running: bool,
) -> Overlap {
    match sessions {
        None => Overlap::Ambiguous("the project's sessions cannot be read".to_string()),
        Some(sessions) if project_session_working(sessions, slug, state_for) => {
            Overlap::Covered("a session of the project".to_string())
        }
        Some(_) if look_running => {
            Overlap::Ambiguous("a look of the project is running".to_string())
        }
        Some(_) => Overlap::Clear,
    }
}

// ---- claims ----------------------------------------------------------------------

/// What a duty's step is also checked against right before it launches.
#[derive(Debug, Clone, Copy)]
pub struct StepTerms<'a> {
    pub duty: &'a Duty,
    /// The watch its duties follow (`KindSpec::source`).
    pub source: &'static str,
    /// It runs on the stronger agent.
    pub strong: bool,
}

/// Why picked work did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotStarted {
    /// Its claim was refused, or another attempt has this turn: nothing the
    /// picker's gates can see.
    Claim(RunSkip),
    /// Stopped right before it launched, or nothing could be read.
    Stopped(RunSkip),
}

/// Reserve picked work and launch it, checked right before it starts with
/// what is read now. `step`: a duty's step; `None` for a look.
fn claim_picked(
    svc: &DoppelService,
    state: &AppHandleState,
    slug: &str,
    selection: &Selection,
    step: Option<StepTerms<'_>>,
    run_id: &str,
    now_ms: u64,
) -> Result<Claim, NotStarted> {
    let read = state.config_store.lock().ok().and_then(|store| {
        let root = store.effective_project(slug).ok().flatten()?.root_path;
        let cfg = super::super::config_for_project(&store, slug);
        let sessions = store.read_sessions().ok().map(|s| s.sessions);
        Some((root, cfg, sessions))
    });
    let Some((root, cfg, sessions)) = read else {
        return Err(NotStarted::Stopped(RunSkip::UnknownProject));
    };
    let repository = repository_of(&root);
    let request = match step {
        Some(terms) => step_request(svc.store(), slug, repository.clone(), selection, terms.duty),
        None => look_request(svc.store(), slug, repository.clone(), selection),
    };
    let subject = request.key.subject.clone();
    let mut reserved = match claim(svc.store(), slug, &request, now_ms) {
        Ok(Claimed::Start(reserved)) => reserved,
        Ok(Claimed::Joined(attempt)) => {
            info!(project = slug, %subject, attempt = attempt.id, "doppel: picked work shares an attempt");
            return Err(NotStarted::Claim(joined_skip(&attempt)));
        }
        Ok(Claimed::Refused(why)) => {
            info!(project = slug, %subject, ?why, "doppel: picked work not reserved");
            return Err(NotStarted::Claim(refusal_skip(why)));
        }
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: reserving picked work failed");
            return Err(NotStarted::Stopped(RunSkip::AlreadyRunning));
        }
    };
    // Read right before the launch; the budget takes the config lock itself.
    let ledger = svc.ledger(slug);
    let now = LaunchNow {
        enabled: cfg.enabled,
        paused: cfg.paused || ledger.paused,
        budget_spent: svc.budget_spent(state, &cfg),
        muted: step.is_some_and(|s| cfg.is_muted(s.source) || ledger.is_muted(s.source)),
        research: step
            .filter(|s| s.strong)
            .map(|s| cfg.research_for(s.duty.kind.work_stage())),
    };
    let overlap = {
        let agents = state.agents.lock().unwrap_or_else(PoisonError::into_inner);
        project_overlap(
            sessions.as_deref(),
            slug,
            |id| agents.state_for(id),
            step.is_some() && svc.is_running(slug),
        )
    };
    let evidence = Evidence {
        run: Some(run_id.to_string()),
        ..Evidence::default()
    };
    let grant = |source: &AttemptSource| launch_grant(now, source);
    match reserved.launch(&repository, &overlap, grant, &evidence, now_ms) {
        Ok(_) => Ok(reserved),
        Err(why) => {
            info!(project = slug, %subject, ?why, "doppel: picked work stopped before it started");
            let skip = stop_skip(&why);
            reserved.give_up(&why, now_ms);
            Err(NotStarted::Stopped(skip))
        }
    }
}

/// Reserve and launch the picker's look in `slug` for `selection`, right
/// before its run `run_id` starts. `Ok`: it is running; [`settle`] it once
/// the run is recorded. A claim refused, or one another attempt has, notes
/// the pick as a look that failed is noted: the picker cannot see the
/// claim, and would choose the same look every beat. Reads the config and
/// runs git: call it off the async runtime.
pub fn claim_look(
    svc: &DoppelService,
    state: &AppHandleState,
    slug: &str,
    selection: &Selection,
    run_id: &str,
    now_ms: u64,
) -> Result<Claim, RunSkip> {
    claim_picked(svc, state, slug, selection, None, run_id, now_ms).map_err(|not| match not {
        NotStarted::Claim(skip) => {
            svc.mutate(slug, |ledger, now| {
                ledger.situation.note_pick(selection, false, now);
                true
            });
            skip
        }
        NotStarted::Stopped(skip) => skip,
    })
}

/// Reserve and launch the picker's step (`selection`) of `terms.duty`,
/// right before its run `run_id` starts. `Ok`: it is running; [`settle`]
/// it once the run is recorded. Its gate passed over a turn that waits
/// ([`step_turn`]). Reads the config and runs git: call it off the async
/// runtime.
pub fn claim_step(
    svc: &DoppelService,
    state: &AppHandleState,
    slug: &str,
    selection: &Selection,
    terms: StepTerms<'_>,
    run_id: &str,
    now_ms: u64,
) -> Result<Claim, RunSkip> {
    claim_picked(svc, state, slug, selection, Some(terms), run_id, now_ms).map_err(
        |not| match not {
            NotStarted::Claim(skip) | NotStarted::Stopped(skip) => skip,
        },
    )
}

/// Settle picked work once its run is recorded: verified when it came
/// back, failed when it did not, with what it cost on the same receipt. A
/// quit before this leaves the recorded run, which recovery adopts.
pub fn settle(
    claim: Claim,
    came_back: bool,
    note: &str,
    cost_micros: Option<u64>,
) -> Option<Attempt> {
    let state = if came_back {
        AttemptState::Verified
    } else {
        AttemptState::Failed
    };
    claim.settle(state, note, cost_micros, now_ms())
}
