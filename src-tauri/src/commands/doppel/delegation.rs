//! Work shared between every source that asks for it, in the app
//! (`raum_core::doppel::store::delegation`).
//!
//! A run that leaves raum (an investigation, an exploration, a duty's step,
//! a picker's look, a fix, a push, a merge) is first reserved as an attempt
//! keyed by project, canonical subject, action and target revision
//! ([`claim`]). Of simultaneous requests for one key — a look's escalation,
//! a click, two subscribers — exactly one gets a [`Claim`]; the others are
//! linked to that attempt and share its result. Right before anything
//! leaves raum the claim is checked again with what is read then
//! ([`Claim::launch`]): every source on its own terms by the shared policy
//! ([`grant`]), the owner's holds, what else is on the subject
//! ([`card_overlap`]) and the project's repository. Only then is the attempt
//! marked running, with its one `launched` receipt. Its result and its cost
//! are recorded together when it settles ([`Claim::settle`]); a claim
//! dropped without that is cancelled, failed or left uncertain, never left
//! reserved.
//!
//! After a restart `runtime::recover_attempts` reconciles what was active
//! from what can be seen ([`observe`]); nothing is started again blindly.
//!
//! The picker and the dispatcher use the same steps: [`picker_request`] and
//! [`fix_request`] build their requests, [`policy_grant`] their check;
//! [`hold_card`], [`hand_back_card`] and [`withdraw`] carry the owner's
//! decline, their hand-back, and a source that stops asking.

use std::path::Path;
use std::sync::PoisonError;

use raum_core::agent::AgentState;
use raum_core::config::WorkStage;
use raum_core::doppel::policy::{Action, Subject, Verdict};
use raum_core::doppel::situation::Action as Pick;
use raum_core::doppel::store::delegation::{
    Attempt, AttemptAction, AttemptKey, AttemptSource, AttemptState, ClaimRefusal, DecisionMode,
    Evidence, Grant, Launch, LaunchVerdict, Observation, Overlap, Provenance, Repository,
    Reservation, ReserveRequest, Settled, Settlement, SourceCancelled, SourceKind, SourceRef,
    StopReason, launch_verdict,
};
use raum_core::doppel::{DoppelItem, DoppelStore, Ledger, RunOutcome, RunRecord, Selection};
use raum_core::store::StoreError;
use tauri::{AppHandle, Manager, Runtime};
use tracing::{info, warn};

use super::service::{DoppelService, Research, RunSkip, now_ms};
use crate::state::AppHandleState;

pub mod picked;
pub mod publication;
#[cfg(test)]
mod tests;

/// The note of a run inside raum that a quit or a crash cut off: its result
/// can never arrive. [`may_rerun_cut_off`] counts these.
pub const CUT_OFF: &str = "raum stopped while it ran; its result cannot arrive any more";

/// The note of an attempt outside raum that was interrupted after it
/// launched: whether it took effect is not known until something shows it.
pub const INTERRUPTED: &str = "it was interrupted; whether it took effect is not known yet";

/// A card's investigation cut off this many times in a row is not started
/// again after a restart: it waits for the owner's click.
const MAX_CUT_OFF_RERUNS: usize = 1;

/// Longest revision kept as it is; a longer one is kept as its hash.
const MAX_REVISION: usize = 200;

// ---- keys --------------------------------------------------------------------

/// The canonical subject of card `item_id`.
pub fn card_subject(item_id: &str) -> String {
    format!("card:{item_id}")
}

/// The canonical subject of duty `duty_id`; what `select` names it too.
pub fn duty_subject(duty_id: &str) -> String {
    format!("duty:{duty_id}")
}

/// The revision of what card `item` is about: the facts it was made from as
/// they stand now (`key#digest`, a fact no longer reported as `key#-`),
/// sorted. A change in any of them is new work; the same evidence is the
/// same work. Empty for a card made from no watch report.
pub fn card_revision(ledger: &Ledger, item: &DoppelItem) -> String {
    let mut parts: Vec<String> = item
        .sources
        .iter()
        .map(|key| {
            let digest = ledger.facts.get(key).map_or("-", |f| f.digest.as_str());
            format!("{key}#{digest}")
        })
        .collect();
    parts.sort();
    parts.dedup();
    let joined = parts.join(",");
    if joined.len() <= MAX_REVISION {
        joined
    } else {
        format!("h:{:016x}", fnv1a(joined.as_bytes()))
    }
}

/// FNV-1a, 64 bits: stable across builds and platforms.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The repository at `root` now: its canonical path, and its `origin`
/// remote without credentials when git can read it. Runs git: call it off
/// the async runtime.
pub fn repository_of(root: &Path) -> Repository {
    let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let path = canonical.to_string_lossy().into_owned();
    let remote = crate::git::git_cmd(&path)
        .args(["config", "--get", "remote.origin.url"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|url| !url.is_empty())
        .map(|url| raum_core::doppel::publish::strip_userinfo(&url));
    Repository { root: path, remote }
}

// ---- sources -------------------------------------------------------------------

/// The owner's own request about `subject` (a click, their typed words):
/// one reference per subject, so a second click links nothing new.
pub fn owner_source(kind: SourceKind, subject: &str) -> SourceRef {
    SourceRef {
        kind,
        reference: format!("owner:{subject}"),
        provenance: Provenance::Owner,
        ..SourceRef::default()
    }
}

/// doppel's own request about `subject`. `outside`: it is derived from text
/// written outside the project (the card is outside input): such a source
/// follows work, never starts or carries it.
pub fn own_source(kind: SourceKind, subject: &str, outside: bool) -> SourceRef {
    SourceRef {
        kind,
        reference: format!("auto:{subject}"),
        provenance: if outside {
            Provenance::Outside
        } else {
            Provenance::Automatic
        },
        ..SourceRef::default()
    }
}

// ---- the check before launch ---------------------------------------------------

/// What the shared policy says about one source's request: `base` is the
/// work's own subject (its stage, where it came from, what the owner said
/// about it), to which the source adds the stages it came from; `decide`
/// answers for a subject (`policy::Now::decide(action, ..).verdict`).
///
/// The owner's request runs wherever the action is doppel's at all; doppel's
/// own only where it runs on its own now, and it waits for the owner where
/// that is what holds it. Outside text never carries work.
pub fn grant(
    source: &AttemptSource,
    base: &Subject,
    decide: &dyn Fn(&Subject) -> Verdict,
) -> Grant {
    let provenance = source.source.provenance;
    if provenance == Provenance::Outside {
        return Grant::Blocked;
    }
    let mut subject = base.clone();
    for stage in &source.source.stages {
        if !subject.stages.contains(stage) {
            subject.stages.push(*stage);
        }
    }
    match (provenance, decide(&subject)) {
        (_, Verdict::Unavailable) => Grant::Blocked,
        (Provenance::Owner, _) | (_, Verdict::Automatic) => Grant::Allowed,
        (_, Verdict::Owner) => Grant::NeedsOwner,
        (_, Verdict::Deferred) => Grant::Blocked,
    }
}

/// [`grant`] for `action` on `base` by `decide` (`|a, s|
/// now.decide(a, s).verdict` with `policy::now` read right before the
/// launch): the check a [`Claim::launch`] takes.
pub fn policy_grant<'a>(
    decide: impl Fn(Action, &Subject) -> Verdict + 'a,
    action: Action,
    base: &'a Subject,
) -> impl Fn(&AttemptSource) -> Grant + 'a {
    move |source: &AttemptSource| grant(source, base, &|subject: &Subject| decide(action, subject))
}

/// What raum can see of an agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionSeen {
    /// raum knows no such session (closed, or never there).
    Gone,
    /// It is there and its state cannot be read.
    Unknown,
    State(AgentState),
}

/// Session `id` as the app sees it now: its live state, else the state it
/// was last saved with. A session list that cannot be read tells nothing.
pub fn session_seen(state: &AppHandleState, id: &str) -> SessionSeen {
    let live = state
        .agents
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .state_for(id);
    if let Some(live) = live {
        return SessionSeen::State(live);
    }
    let sessions = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_sessions().ok());
    let Some(sessions) = sessions else {
        return SessionSeen::Unknown;
    };
    match sessions.sessions.iter().find(|s| s.session_id == id) {
        Some(session) => session
            .last_state
            .map_or(SessionSeen::Unknown, SessionSeen::State),
        None => SessionSeen::Gone,
    }
}

/// Who else is on card `item` now: the owner, when they took its fix over or
/// it was handed to them; a session that claims it and is at work, or
/// whose state cannot be read. doppel's own work follows the first and
/// waits on the second; the owner's request goes ahead either way.
pub fn card_overlap(item: &DoppelItem, seen: impl Fn(&str) -> SessionSeen) -> Overlap {
    if item.fix_taken_over || item.fix_handed_over {
        return Overlap::Covered("you".to_string());
    }
    let Some(session) = item.claimed_by.as_deref() else {
        return Overlap::Clear;
    };
    match seen(session) {
        SessionSeen::State(AgentState::Working | AgentState::Waiting) => {
            Overlap::Covered(format!("the session {session}"))
        }
        SessionSeen::Unknown => Overlap::Ambiguous(format!(
            "the session {session} claims it and its state cannot be read"
        )),
        SessionSeen::State(_) | SessionSeen::Gone => Overlap::Clear,
    }
}

// ---- claims ----------------------------------------------------------------------

/// What [`claim`] got.
#[derive(Debug)]
pub enum Claimed {
    /// A new attempt, reserved for this request: check it with
    /// [`Claim::launch`] right before anything leaves raum.
    Start(Claim),
    /// The key's attempt, active or verified, which this source now shares:
    /// start nothing.
    Joined(Box<Attempt>),
    /// Nothing reserved, and why.
    Refused(ClaimRefusal),
}

/// Reserve an attempt for `request`, or join the one its key has.
pub fn claim(
    store: &DoppelStore,
    slug: &str,
    request: &ReserveRequest,
    now_ms: u64,
) -> Result<Claimed, StoreError> {
    Ok(match store.reserve_attempt(slug, request, now_ms)? {
        Reservation::New(attempt) => Claimed::Start(Claim {
            store: store.clone(),
            slug: slug.to_string(),
            attempt,
            launched: false,
            done: false,
        }),
        Reservation::Joined { attempt, .. } => Claimed::Joined(attempt),
        Reservation::Refused(why) => Claimed::Refused(why),
    })
}

/// One reserved attempt this caller carries out. Dropped without
/// [`Self::settle`]: cancelled when it never launched; once launched,
/// failed when it ran inside raum (its result cannot arrive any more) and
/// uncertain when it ran outside (whether it took effect is not known).
#[derive(Debug)]
pub struct Claim {
    store: DoppelStore,
    slug: String,
    attempt: Box<Attempt>,
    launched: bool,
    done: bool,
}

impl Claim {
    /// The attempt as it stands after this claim's last step.
    pub fn attempt(&self) -> &Attempt {
        &self.attempt
    }

    /// The last check, right before anything leaves raum, with what is read
    /// now: `repository` (the project's now), `overlap`, and `grant` per
    /// source ([`policy_grant`]). On `Ok` the attempt is running with
    /// `evidence` and its one `launched` receipt, committed: launch it.
    /// Carried by the returned mode's request. On `Err` nothing was
    /// launched; give the reservation up with [`Self::give_up`] (dropping
    /// it does the same).
    pub fn launch(
        &mut self,
        repository: &Repository,
        overlap: &Overlap,
        grant: impl Fn(&AttemptSource) -> Grant,
        evidence: &Evidence,
        now_ms: u64,
    ) -> Result<DecisionMode, StopReason> {
        let sources = self.store.attempt_sources(&self.slug, self.attempt.id);
        let held = self
            .store
            .is_held(&self.slug, &self.attempt.subject, self.attempt.action);
        if let LaunchVerdict::Stop(why) =
            launch_verdict(&self.attempt, &sources, repository, overlap, held, grant)
        {
            return Err(why);
        }
        match self
            .store
            .begin_attempt(&self.slug, self.attempt.id, evidence, now_ms)
        {
            Ok(Launch::Go(attempt)) => {
                let mode = attempt.launched_by.unwrap_or(DecisionMode::Automatic);
                self.attempt = attempt;
                self.launched = true;
                Ok(mode)
            }
            Ok(Launch::Refused(attempt)) => {
                self.attempt = attempt;
                self.done = self.attempt.state.is_terminal();
                Err(if self.done {
                    StopReason::NoSource
                } else {
                    StopReason::NotReserved
                })
            }
            Ok(Launch::Missing) => {
                self.done = true;
                Err(StopReason::NotReserved)
            }
            Err(e) => {
                warn!(project = %self.slug, error = %e, "doppel: launching an attempt failed");
                Err(StopReason::NotReserved)
            }
        }
    }

    /// Add what identifies the work outside SQLite once it is known (the
    /// fix's session, a pushed commit): what recovery checks.
    pub fn record(&mut self, evidence: &Evidence, now_ms: u64) {
        match self
            .store
            .record_evidence(&self.slug, self.attempt.id, evidence, now_ms)
        {
            Ok(Some(attempt)) => *self.attempt = attempt,
            Ok(None) => {}
            Err(e) => warn!(project = %self.slug, error = %e, "doppel: recording evidence failed"),
        }
    }

    /// Settle it as `state` with its cost, as the request that launched it
    /// decided. Returns the attempt as settled; `None` when it had settled
    /// before (recovery, a second writer) or could not be written.
    pub fn settle(
        self,
        state: AttemptState,
        note: &str,
        cost_micros: Option<u64>,
        now_ms: u64,
    ) -> Option<Attempt> {
        self.settle_with(state, note, cost_micros, Evidence::default(), now_ms)
    }

    /// Commit the proof and the result in the same transaction.
    pub fn settle_with(
        mut self,
        state: AttemptState,
        note: &str,
        cost_micros: Option<u64>,
        evidence: Evidence,
        now_ms: u64,
    ) -> Option<Attempt> {
        self.done = true;
        let mode = self.attempt.launched_by.unwrap_or(DecisionMode::Automatic);
        let settlement = Settlement::new(state, mode)
            .note(note)
            .cost(cost_micros)
            .evidence(evidence);
        match self
            .store
            .settle_attempt(&self.slug, self.attempt.id, &settlement, now_ms)
        {
            Ok(Settled::Now(attempt)) => Some(*attempt),
            Ok(Settled::Already(_) | Settled::Missing) => None,
            Err(e) => {
                warn!(project = %self.slug, error = %e, "doppel: settling an attempt failed");
                None
            }
        }
    }

    /// Give a reservation up that a check stopped: cancelled with why.
    pub fn give_up(mut self, why: &StopReason, now_ms: u64) {
        self.done = true;
        if self.launched {
            return;
        }
        let cancelled =
            Settlement::new(AttemptState::Cancelled, DecisionMode::Automatic).note(why.note());
        if let Err(e) = self
            .store
            .settle_attempt(&self.slug, self.attempt.id, &cancelled, now_ms)
        {
            warn!(project = %self.slug, error = %e, "doppel: giving an attempt up failed");
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let (state, note) = if !self.launched {
            (AttemptState::Cancelled, "it did not start")
        } else if self.attempt.action.runs_inside_raum() {
            (AttemptState::Failed, CUT_OFF)
        } else {
            (AttemptState::Uncertain, INTERRUPTED)
        };
        let mode = self.attempt.launched_by.unwrap_or(DecisionMode::Automatic);
        let settlement = Settlement::new(state, mode).note(note);
        if let Err(e) =
            self.store
                .settle_attempt(&self.slug, self.attempt.id, &settlement, now_ms())
        {
            warn!(project = %self.slug, error = %e, "doppel: an abandoned attempt was not settled");
        }
    }
}

/// What a request that joined `attempt` reports: busy while it runs, nothing
/// new once its result is there.
pub fn joined_skip(attempt: &Attempt) -> RunSkip {
    if attempt.state.is_active() {
        RunSkip::AlreadyRunning
    } else {
        RunSkip::NothingNew
    }
}

/// What a refused request reports.
pub fn refusal_skip(why: ClaimRefusal) -> RunSkip {
    match why {
        ClaimRefusal::HeldByOwner | ClaimRefusal::OutsideSource | ClaimRefusal::RetryLimit => {
            RunSkip::Disabled
        }
        ClaimRefusal::CoolingDown { .. } => RunSkip::NothingNew,
        ClaimRefusal::OtherRepository | ClaimRefusal::Unreadable => RunSkip::AlreadyRunning,
        ClaimRefusal::Invalid(_) => RunSkip::UnknownProject,
    }
}

/// What a launch a check stopped reports.
pub fn stop_skip(why: &StopReason) -> RunSkip {
    match why {
        StopReason::Covered(_) | StopReason::Ambiguous(_) => RunSkip::SessionWorking,
        StopReason::HeldByOwner | StopReason::NeedsOwner | StopReason::NotAllowed => {
            RunSkip::Disabled
        }
        StopReason::NotReserved | StopReason::OtherRepository | StopReason::NoSource => {
            RunSkip::AlreadyRunning
        }
    }
}

/// A run's cost in millionths of a dollar: reported, else estimated.
pub fn run_cost(record: &RunRecord) -> Option<u64> {
    record
        .cost_usd
        .or(record.estimated_cost_usd)
        .map(|usd| (usd.max(0.0) * 1e6).round() as u64)
}

// ---- investigations -----------------------------------------------------------------

/// What an investigation acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResearchTarget {
    pub key: AttemptKey,
    /// The work's own subject for the policy.
    pub subject: Subject,
    /// The card was made from outside text.
    pub outside: bool,
}

/// The key of `what` in `ledger`: a live card's investigation at the
/// revision of its evidence, or a clicked exploration of an `evolve` duty.
/// `None`: the card is gone or closed.
pub fn research_target(ledger: &Ledger, what: &Research) -> Option<ResearchTarget> {
    match what {
        Research::Item(id) => {
            let item = ledger
                .items
                .iter()
                .find(|i| &i.id == id && i.status.is_live())?;
            Some(ResearchTarget {
                key: AttemptKey::new(
                    card_subject(id),
                    AttemptAction::Investigate,
                    card_revision(ledger, item),
                ),
                subject: super::policy::subject_for(Action::Investigate, item),
                outside: item.outside_input,
            })
        }
        Research::Explore(duty_id) => Some(ResearchTarget {
            key: AttemptKey::new(duty_subject(duty_id), AttemptAction::Explore, ""),
            subject: Subject::stage(WorkStage::Plan),
            outside: false,
        }),
    }
}

/// Who asks for an investigation: `given` (an outcome's step, a
/// responsibility), else the click or doppel's own. `manual` is the owner's
/// click whatever `given` says; without it no source is the owner's, and
/// one about a card made from outside text is outside.
pub fn research_source(
    target: &ResearchTarget,
    manual: bool,
    given: Option<SourceRef>,
) -> SourceRef {
    let subject = &target.key.subject;
    let mut source = given.unwrap_or_else(|| {
        if manual {
            owner_source(SourceKind::Click, subject)
        } else {
            own_source(SourceKind::Other, subject, target.outside)
        }
    });
    source.provenance = match source.provenance {
        _ if manual => Provenance::Owner,
        _ if target.outside => Provenance::Outside,
        Provenance::Owner => Provenance::Automatic,
        other => other,
    };
    source
}

/// Reserve and launch the investigation `what` for run `run_id`, checked
/// right before it starts. `Ok`: it is running; settle the claim with its
/// result and cost. Reads the config and runs git: call it off the async
/// runtime.
pub fn claim_research<R: Runtime>(
    svc: &DoppelService,
    app: &AppHandle<R>,
    slug: &str,
    what: &Research,
    manual: bool,
    source: Option<SourceRef>,
    run_id: &str,
) -> Result<Claim, RunSkip> {
    let state: tauri::State<'_, AppHandleState> = app.state();
    let root = {
        let store = state.config_store.lock().map_err(|_| RunSkip::Disabled)?;
        store
            .effective_project(slug)
            .ok()
            .flatten()
            .ok_or(RunSkip::UnknownProject)?
            .root_path
    };
    let repository = repository_of(&root);
    let ledger = svc.ledger(slug);
    let target = research_target(&ledger, what).ok_or(RunSkip::NothingNew)?;
    let request = ReserveRequest {
        repository: repository.clone(),
        key: target.key.clone(),
        source: research_source(&target, manual, source),
        explicit_retry: manual,
    };
    let mut reserved = match claim(svc.store(), slug, &request, now_ms()) {
        Ok(Claimed::Start(reserved)) => reserved,
        Ok(Claimed::Joined(attempt)) => return Err(joined_skip(&attempt)),
        Ok(Claimed::Refused(why)) => {
            info!(project = slug, ?why, "doppel: investigation not reserved");
            return Err(refusal_skip(why));
        }
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: reserving an investigation failed");
            return Err(RunSkip::AlreadyRunning);
        }
    };
    let overlap = match what {
        Research::Item(id) => ledger
            .items
            .iter()
            .find(|i| &i.id == id)
            .map_or(Overlap::Clear, |item| {
                card_overlap(item, |session| session_seen(&state, session))
            }),
        Research::Explore(_) => Overlap::Clear,
    };
    let policy = super::policy::now(&state, svc, slug);
    let check = policy_grant(
        |action, subject| policy.decide(action, subject).verdict,
        Action::Investigate,
        &target.subject,
    );
    let evidence = Evidence {
        run: Some(run_id.to_string()),
        ..Evidence::default()
    };
    // Bind only the initiating responsibility. A subscriber cannot
    // authorize a launch on behalf of the request that won the claim.
    if request.source.kind == SourceKind::Responsibility
        && !svc
            .store()
            .workflow_bind_attempt(
                slug,
                &request.source.reference,
                reserved.attempt().id,
                now_ms(),
            )
            .unwrap_or(false)
    {
        reserved.give_up(&StopReason::NoSource, now_ms());
        return Err(RunSkip::NothingNew);
    }
    let current_grant = |source: &AttemptSource| {
        if source.source.kind == SourceKind::Responsibility && source.source != request.source {
            return Grant::Blocked;
        }
        check(source)
    };
    match reserved.launch(&repository, &overlap, current_grant, &evidence, now_ms()) {
        Ok(_) => Ok(reserved),
        Err(why) => {
            info!(
                project = slug,
                ?why,
                "doppel: investigation stopped before it started"
            );
            let skip = stop_skip(&why);
            reserved.give_up(&why, now_ms());
            Err(skip)
        }
    }
}

/// Whether the investigation of card `item_id`, which the quit cut off, is
/// started again after this restart: not when it was cut off more than
/// [`MAX_CUT_OFF_RERUNS`] times in a row (it was started again already and
/// cut off again).
pub fn may_rerun_cut_off(store: &DoppelStore, slug: &str, item_id: &str) -> bool {
    let attempts = store.attempts_of(slug, &card_subject(item_id), AttemptAction::Investigate);
    let cut_off = attempts
        .iter()
        .rev()
        .filter(|a| a.state.is_terminal())
        .take_while(|a| a.state == AttemptState::Failed && a.note.as_deref() == Some(CUT_OFF))
        .count();
    cut_off <= MAX_CUT_OFF_RERUNS
}

// ---- recovery --------------------------------------------------------------------------

/// What can be seen after a restart of `attempt`'s work, from the project's
/// ledger and its sessions, by exact identity only: the run id, the fix's
/// session, the pushed commit, the pull request. A run inside raum that
/// left no record can never deliver; work outside raum that shows nothing
/// is unknown.
pub fn observe(
    ledger: &Ledger,
    attempt: &Attempt,
    seen: impl Fn(&str) -> SessionSeen,
) -> Observation {
    if attempt.action.runs_inside_raum() {
        let run = attempt
            .evidence
            .run
            .as_deref()
            .filter(|id| !id.is_empty())
            .and_then(|id| ledger.runs.iter().rev().find(|r| r.id == id));
        return match run {
            Some(run) if run.outcome == RunOutcome::Failed => {
                Observation::Failed("its run failed".to_string())
            }
            Some(run) => Observation::Succeeded {
                cost_micros: run_cost(run),
            },
            None => Observation::Failed(CUT_OFF.to_string()),
        };
    }
    // A correction records its session only after spawn succeeds. This
    // proves the launch even if the worker has already exited, never readiness.
    if attempt.action == AttemptAction::Fix && attempt.subject.starts_with("release:") {
        return if attempt
            .evidence
            .session
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            Observation::Succeeded { cost_micros: None }
        } else {
            Observation::Unknown
        };
    }
    let item = attempt
        .subject
        .strip_prefix("card:")
        .and_then(|id| ledger.items.iter().find(|i| i.id == id));
    let Some(item) = item else {
        return Observation::Unknown;
    };
    match attempt.action {
        AttemptAction::Fix => fix_seen(item, attempt, seen),
        AttemptAction::Push => publication::push_seen(item, attempt),
        AttemptAction::Merge => publication::merge_seen(item, attempt),
        _ => Observation::Unknown,
    }
}

/// A fix's attempt is its session started on the card: proven by the card
/// recording one since the launch, or by its own session being there. The
/// owner who took it over, or another session at work on the card, has it
/// now.
fn fix_seen(
    item: &DoppelItem,
    attempt: &Attempt,
    seen: impl Fn(&str) -> SessionSeen,
) -> Observation {
    if item.fix_taken_over {
        return Observation::TakenOver("you".to_string());
    }
    let own = attempt.evidence.session.as_deref();
    let launched = attempt.launched_at_ms.unwrap_or(attempt.created_at_ms);
    if let Some(started) = item.fix_session.as_deref()
        && own.is_none_or(|s| s == started)
        && item.dispatched_at_ms >= launched
    {
        return Observation::Succeeded { cost_micros: None };
    }
    if let Some(own) = own
        && seen(own) != SessionSeen::Gone
    {
        return Observation::Succeeded { cost_micros: None };
    }
    if let Some(other) = item.claimed_by.as_deref().filter(|c| own != Some(*c))
        && matches!(
            seen(other),
            SessionSeen::State(AgentState::Working | AgentState::Waiting)
        )
    {
        return Observation::TakenOver(format!("the session {other}"));
    }
    Observation::Unknown
}

// ---- for the picker and the dispatcher -------------------------------------------------

/// The request the picker makes for `selection` (`pick::start`): a look
/// about its subject, or a duty's step, as doppel's own. The target is the
/// date its reason cites: newer evidence is new work, the same evidence
/// shares the attempt and its result.
pub fn picker_request(repository: Repository, selection: &Selection) -> ReserveRequest {
    let (action, subject) = match &selection.action {
        Pick::Look => (AttemptAction::Look, selection.subject.clone()),
        Pick::DutyStep { duty_id } => (AttemptAction::Step, duty_subject(duty_id)),
    };
    let source = SourceRef {
        kind: SourceKind::Picker,
        reference: format!("picker:{subject}"),
        provenance: Provenance::Automatic,
        ..SourceRef::default()
    };
    ReserveRequest {
        repository,
        key: AttemptKey::new(subject, action, selection.evidence_at_ms.to_string()),
        source,
        explicit_retry: false,
    }
}

/// The request for a fix of card `item` at the revision of its evidence:
/// the owner's click (`owner`, an explicit try again over one left
/// uncertain), else doppel's own (outside when the card is). Check it with
/// [`policy_grant`] for `Action::Fix` on `policy::subject_for(Action::Fix,
/// item)` and [`card_overlap`]; launch right before the worktree is made,
/// record the session once it runs ([`Claim::record`]), and settle it
/// verified once the card records the fix started.
pub fn fix_request(
    repository: Repository,
    ledger: &Ledger,
    item: &DoppelItem,
    owner: bool,
) -> ReserveRequest {
    let subject = card_subject(&item.id);
    let source = if owner {
        owner_source(SourceKind::Click, &subject)
    } else {
        own_source(SourceKind::Other, &subject, item.outside_input)
    };
    ReserveRequest {
        repository,
        key: AttemptKey::new(subject, AttemptAction::Fix, card_revision(ledger, item)),
        source,
        explicit_retry: owner,
    }
}

/// The owner declined `actions` on card `item_id` ("Not this one", "Not
/// now") or took its fix over: doppel starts none of them on its own until
/// they hand it back, whatever the settings allow later. Returns whether it
/// was recorded.
pub fn hold_card(
    store: &DoppelStore,
    slug: &str,
    repository: &Repository,
    item_id: &str,
    actions: &[AttemptAction],
    why: &str,
) -> bool {
    match store.hold_for_owner(
        slug,
        repository,
        &card_subject(item_id),
        actions,
        why,
        now_ms(),
    ) {
        Ok(_) => true,
        Err(e) => {
            warn!(project = slug, error = %e, "doppel: recording the owner's hold failed");
            false
        }
    }
}

/// The owner handed `actions` on card `item_id` back: doppel may start them
/// again within the settings in force. Returns how many attempts were held.
pub fn hand_back_card(
    store: &DoppelStore,
    slug: &str,
    item_id: &str,
    actions: &[AttemptAction],
) -> usize {
    let subject = card_subject(item_id);
    actions
        .iter()
        .map(|&action| {
            store
                .hand_back(slug, &subject, action, now_ms())
                .unwrap_or_else(|e| {
                    warn!(project = slug, error = %e, "doppel: handing a step back failed");
                    0
                })
        })
        .sum()
}

/// Source `reference` stops asking (an outcome cancelled, a responsibility
/// ended): what it alone carried and had not started is cancelled; work
/// another source still asks for goes on for that one.
pub fn withdraw(store: &DoppelStore, slug: &str, reference: &str) -> Vec<SourceCancelled> {
    store
        .cancel_source(slug, reference, now_ms())
        .unwrap_or_else(|e| {
            warn!(project = slug, error = %e, "doppel: withdrawing a source failed");
            Vec::new()
        })
}
