//! The `attempts`, `attempt_sources` and `action_receipts` tables: one
//! effort shared by every source that asks doppel for the same action.
//!
//! * An **attempt** is one try at one action (an investigation, a fix, a
//!   push, …) on one canonical subject at one target revision, in one
//!   project and repository ([`AttemptKey`], [`Repository`]). A partial
//!   unique index over the active states (`reserved`, `running`,
//!   `uncertain`) keeps a second one from being written for the same
//!   project, subject, action and revision, whoever asks: a look's
//!   escalation, a click, an accepted responsibility or an outcome's step.
//!   A try after a known failure, or the owner's explicit retry, is the next
//!   `generation` of the same key.
//! * Every **source** that asks is linked to the attempt ([`AttemptSource`])
//!   and checked on its own: a later one shares the attempt and its result
//!   and never widens what it does. Withdrawing one leaves the attempt to
//!   the others; an attempt nothing carries any more is cancelled before it
//!   starts.
//! * An **action receipt** ([`ActionReceipt`]) records what an attempt did
//!   (launched, verified, failed, …) under a deduplication key, written
//!   once. The settling receipt carries the cost, so result and cost are
//!   counted from the same row.
//!
//! The reservation is committed before anything outside SQLite happens
//! ([`DoppelStore::reserve_attempt`], then [`DoppelStore::begin_attempt`]
//! right before the launch). After a restart an attempt still active is
//! reconciled from what can be observed ([`recovery_step`]): a result that
//! is there is adopted, a proven failure is recorded, and anything else
//! stays `uncertain` for the owner. Nothing is started again blindly.
//!
//! The owner's decline or takeover holds a subject and action
//! ([`DoppelStore::hold_for_owner`]): no automatic source starts it again
//! until the owner hands it back ([`DoppelStore::hand_back`]). A permission
//! granted again later does not lift a hold.
//!
//! Every row keeps its whole record as JSON in `body`; the other columns
//! index it and are rewritten from it on every write. Row ids and the
//! project come from their columns (adoption of a removed project rewrites
//! the column only). Attempt ids are `AUTOINCREMENT`, never reused, so a
//! receipt's deduplication key (`a<id>:…`) names one attempt forever. All
//! three tables are per project (`PROJECT_TABLES`): `forget` clears them,
//! and adopting a removed project carries them, still bound to their
//! repository.

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::{DbError, DoppelStore, ensure_live};
use crate::config::WorkStage;
use crate::store::StoreError;

#[cfg(test)]
mod tests;

/// Attempts of one key that may fail before an automatic source waits for
/// the owner: after these, only the owner's click starts it again.
pub const MAX_AUTO_FAILURES: u32 = 3;
/// After a known failure an automatic source waits this long before the
/// next generation of the same key.
pub const RETRY_AFTER_FAILURE_MS: u64 = 60 * 60 * 1000;
/// Sources linked to one attempt, at most. A further one shares its result
/// without being recorded.
pub const MAX_SOURCES: usize = 32;
/// Longest subject, target or reference accepted, and longest note kept, in
/// bytes.
pub const MAX_FIELD: usize = 512;

const ACTIVE_STATES: &str = "('reserved', 'running', 'uncertain')";

/// What an attempt does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AttemptAction {
    /// A look the picker started on its own.
    Look,
    /// A duty's model step.
    Step,
    /// A stronger agent's read-only investigation.
    Investigate,
    /// An exploration the owner clicked.
    Explore,
    /// A fix session in a fresh worktree.
    Fix,
    /// raum pushes a fix's commit and opens its pull request.
    Push,
    /// A merge on GitHub.
    Merge,
    /// A read-only check against the project's infrastructure.
    Probe,
    /// Written by a newer raum: this build neither starts nor rewrites it.
    #[default]
    #[serde(other)]
    Other,
}

impl AttemptAction {
    pub const ALL: [Self; 8] = [
        Self::Look,
        Self::Step,
        Self::Investigate,
        Self::Explore,
        Self::Fix,
        Self::Push,
        Self::Merge,
        Self::Probe,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Look => "look",
            Self::Step => "step",
            Self::Investigate => "investigate",
            Self::Explore => "explore",
            Self::Fix => "fix",
            Self::Push => "push",
            Self::Merge => "merge",
            Self::Probe => "probe",
            Self::Other => "other",
        }
    }

    /// The action stored as `label`; [`Self::Other`] for one this build
    /// does not know.
    pub fn parse(label: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|a| a.as_str() == label)
            .unwrap_or(Self::Other)
    }

    /// A run inside raum's own process: quitting stops it and a crash cuts
    /// it off from the process that reads its result, so one still marked
    /// running after a restart can never deliver.
    pub fn runs_inside_raum(self) -> bool {
        matches!(
            self,
            Self::Look | Self::Step | Self::Investigate | Self::Explore | Self::Probe
        )
    }
}

/// Where an attempt stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AttemptState {
    /// Reserved: nothing outside SQLite has happened yet.
    Reserved,
    /// Launched: it may have had effects outside SQLite.
    Running,
    /// Launched, and nothing shows whether it worked: it waits for an
    /// observation or the owner, and keeps its key meanwhile.
    Uncertain,
    /// Its result was seen.
    Verified,
    /// It provably did not work.
    Failed,
    /// Ended without a result of its own: never started, withdrawn, or left
    /// to someone else. Also what a state this build does not know reads as.
    #[default]
    #[serde(other)]
    Cancelled,
}

impl AttemptState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Running => "running",
            Self::Uncertain => "uncertain",
            Self::Verified => "verified",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Holds its key: no second attempt of it may be written.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Reserved | Self::Running | Self::Uncertain)
    }

    /// Settled for good: nothing changes it any more.
    pub fn is_terminal(self) -> bool {
        !self.is_active()
    }
}

/// Who stands behind a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Provenance {
    /// The owner's click, or their own typed words: it may start what is not
    /// switched off, and a hold does not stop it.
    Owner,
    /// doppel on its own, from what the project itself shows: it starts only
    /// where the settings let it run on its own, and never over a hold.
    Automatic,
    /// Derived from text written outside the project, or of unknown origin:
    /// it may follow an attempt and read its result, never start or carry
    /// one.
    #[default]
    #[serde(other)]
    Outside,
}

/// What kind of source asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// A click in the chat or a card's menu.
    Click,
    /// The owner's own typed words in the chat.
    Chat,
    /// A look's escalation.
    Look,
    /// A duty's step.
    Duty,
    /// The picker (`select::rank_work`).
    Picker,
    /// An accepted responsibility.
    Responsibility,
    /// A step of an accepted outcome.
    Outcome,
    /// raum's own catch-up after a restart.
    Recovery,
    #[default]
    #[serde(other)]
    Other,
}

/// Whether a source still asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Active,
    /// Withdrawn: it carries nothing any more.
    #[default]
    #[serde(other)]
    Cancelled,
}

impl SourceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Who decided what a receipt records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DecisionMode {
    /// The owner's request carried it.
    Owner,
    /// doppel's own, under the settings in force.
    Automatic,
    /// raum's catch-up after a restart, from what it observed.
    #[default]
    #[serde(other)]
    Recovery,
}

/// What a receipt records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptEffect {
    /// It started: the one paid start.
    Launched,
    Verified,
    Failed,
    Uncertain,
    Cancelled,
    /// The owner holds the step.
    Held,
    /// The owner handed it back.
    HandedBack,
    /// A caller's own record about the attempt (a push it made, say).
    Noted,
    #[default]
    #[serde(other)]
    Other,
}

impl ReceiptEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Launched => "launched",
            Self::Verified => "verified",
            Self::Failed => "failed",
            Self::Uncertain => "uncertain",
            Self::Cancelled => "cancelled",
            Self::Held => "held",
            Self::HandedBack => "handed_back",
            Self::Noted => "noted",
            Self::Other => "other",
        }
    }

    fn of(state: AttemptState) -> Self {
        match state {
            AttemptState::Verified => Self::Verified,
            AttemptState::Failed => Self::Failed,
            AttemptState::Uncertain => Self::Uncertain,
            AttemptState::Cancelled => Self::Cancelled,
            AttemptState::Reserved | AttemptState::Running => Self::Other,
        }
    }
}

/// The repository an attempt belongs to: the project's checkout by its
/// canonical path, and where it pushes. A project that now points at
/// another checkout or remote does not inherit the work.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Repository {
    pub root: String,
    /// The `origin` remote without credentials, when it could be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
}

impl Repository {
    /// The same checkout, and the same remote where both are known.
    pub fn matches(&self, other: &Self) -> bool {
        self.root == other.root
            && match (&self.remote, &other.remote) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }
}

/// What makes two requests the same work: the canonical subject, the
/// action and the target revision. With the project, the key of at most
/// one active attempt.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AttemptKey {
    /// Made by code: `card:<id>`, `duty:<id>`, a selection's subject.
    pub subject: String,
    pub action: AttemptAction,
    /// The revision of what it acts on (a commit, a fact digest); empty
    /// when none applies.
    pub target: String,
}

impl AttemptKey {
    pub fn new(
        subject: impl Into<String>,
        action: AttemptAction,
        target: impl Into<String>,
    ) -> Self {
        Self {
            subject: subject.into(),
            action,
            target: target.into(),
        }
    }

    fn invalid(&self) -> Option<&'static str> {
        if self.subject.trim().is_empty() {
            Some("an attempt needs a subject")
        } else if self.action == AttemptAction::Other {
            Some("an action this version of raum does not know")
        } else if self.subject.len() > MAX_FIELD || self.target.len() > MAX_FIELD {
            Some("a subject or target too long to keep")
        } else {
            None
        }
    }
}

/// One source asking for an attempt, as the caller names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct SourceRef {
    pub kind: SourceKind,
    /// Who asks, the same across repeats of one request (`owner:card:ab12`,
    /// `auto:card:ab12`, `outcome:7#ci`): a repeat links nothing new.
    pub reference: String,
    /// The revision of the source's own terms (an outcome's revision);
    /// empty when none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub revision: String,
    pub provenance: Provenance,
    /// The stages the request came from, beside the action's own: each one
    /// limits what an automatic source may do.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<WorkStage>,
    /// What it covers, as the source names it (`@all`, a project), if it
    /// says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}

/// What identifies an attempt's work outside SQLite: what recovery checks
/// before anything is tried again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Evidence {
    /// The headless run (`RunRecord::id`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// The agent session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// A CI run or another external reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
}

impl Evidence {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Take what `other` knows that this does not: what was recorded first
    /// stays, so a late or stale writer cannot re-point an attempt.
    pub fn merge(&mut self, other: &Self) {
        if self.run.is_none() {
            self.run.clone_from(&other.run);
        }
        if self.session.is_none() {
            self.session.clone_from(&other.session);
        }
        if self.branch.is_none() {
            self.branch.clone_from(&other.branch);
        }
        if self.commit.is_none() {
            self.commit.clone_from(&other.commit);
        }
        if self.external.is_none() {
            self.external.clone_from(&other.external);
        }
        if self.pr.is_none() {
            self.pr = other.pr;
        }
    }
}

/// One try at one action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Attempt {
    /// Row id, from its column; never reused.
    #[serde(skip)]
    pub id: i64,
    /// From its column.
    #[serde(skip)]
    pub project: String,
    pub repository: Repository,
    pub subject: String,
    pub action: AttemptAction,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// 1 for the first attempt of its key, one more for each after it.
    pub generation: u32,
    pub state: AttemptState,
    /// The owner declined or took over this subject and action: no
    /// automatic source starts it until they hand it back.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
    /// Whose request carried it when it launched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launched_by: Option<DecisionMode>,
    #[serde(skip_serializing_if = "Evidence::is_empty")]
    pub evidence: Evidence,
    /// Code-made: why it ended the way it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// What it cost, in millionths of a dollar, once known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_micros: Option<u64>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launched_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settled_at_ms: Option<u64>,
}

impl Attempt {
    pub fn key(&self) -> AttemptKey {
        AttemptKey::new(self.subject.clone(), self.action, self.target.clone())
    }
}

/// A source linked to an attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AttemptSource {
    /// Row id, from its column.
    #[serde(skip)]
    pub id: i64,
    /// From its column.
    #[serde(skip)]
    pub attempt_id: i64,
    pub source: SourceRef,
    pub state: SourceState,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// What an attempt did, once per deduplication key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ActionReceipt {
    /// Row id, from its column.
    #[serde(skip)]
    pub id: i64,
    /// From its column.
    #[serde(skip)]
    pub attempt_id: i64,
    pub dedup_key: String,
    pub mode: DecisionMode,
    pub effect: ReceiptEffect,
    /// The exact target: `<action> <subject>@<target>`.
    pub target: String,
    /// Found after a restart, not seen as it happened.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub adopted: bool,
    pub at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_micros: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A receipt a caller records about an attempt itself (a push it made).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewReceipt {
    pub attempt_id: i64,
    /// Unique per project: a second receipt under it is not written.
    pub dedup_key: String,
    pub mode: DecisionMode,
    pub effect: ReceiptEffect,
    pub cost_micros: Option<u64>,
    pub note: Option<String>,
}

/// One request for an attempt.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReserveRequest {
    pub repository: Repository,
    pub key: AttemptKey,
    pub source: SourceRef,
    /// The owner explicitly asks to try again over an attempt that stays
    /// uncertain. Means nothing for another source.
    pub explicit_retry: bool,
}

impl ReserveRequest {
    fn invalid(&self) -> Option<&'static str> {
        if let Some(why) = self.key.invalid() {
            return Some(why);
        }
        if self.source.reference.trim().is_empty() {
            return Some("a source needs a reference");
        }
        if self.source.reference.len() > MAX_FIELD {
            return Some("a source reference too long to keep");
        }
        if self.repository.root.trim().is_empty() {
            return Some("an attempt needs its repository");
        }
        None
    }
}

/// What [`DoppelStore::reserve_attempt`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reservation {
    /// A new attempt, reserved with this source linked. Nothing outside
    /// SQLite has happened: check, then [`DoppelStore::begin_attempt`] right
    /// before the launch, or settle it as cancelled.
    New(Box<Attempt>),
    /// The key has an attempt already — active, or verified at this target
    /// for a source that may share its result. The source is linked to it
    /// (`linked`: newly). Nothing is to be started.
    Joined { attempt: Box<Attempt>, linked: bool },
    /// Nothing written.
    Refused(ClaimRefusal),
}

/// Why a request got no attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimRefusal {
    /// The owner declined or took over this subject and action: it waits
    /// for their hand-back.
    HeldByOwner,
    /// A source derived from outside text never starts work.
    OutsideSource,
    /// Enough attempts of this key failed: it waits for the owner.
    RetryLimit,
    /// A known failure is recent: an automatic source may try again then.
    CoolingDown {
        until_ms: u64,
    },
    /// The active attempt of this key belongs to another repository: it
    /// waits until that is settled.
    OtherRepository,
    /// A row of this key could not be read: nothing is risked over it.
    Unreadable,
    Invalid(&'static str),
}

/// What a key's rows say, for [`claim_rule`].
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyHistory<'a> {
    /// Its active attempt, if any.
    pub active: Option<&'a Attempt>,
    /// Its settled attempt of the highest generation.
    pub latest: Option<&'a Attempt>,
    /// How many of its attempts failed.
    pub failures: u32,
    /// The owner holds this subject and action (any target).
    pub held: bool,
}

/// What one more request for a key gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimRule {
    /// Reserve the next generation.
    Start,
    /// Link the source to this attempt; nothing starts.
    Join(i64),
    /// The owner's explicit retry: this uncertain attempt fails and the next
    /// generation is reserved.
    Supersede(i64),
    Refuse(ClaimRefusal),
}

/// The rule for one more request, from the key's history alone.
///
/// An active attempt is joined, whoever asks: one at a time per key (the
/// owner's explicit retry of an uncertain one is the exception). With none
/// active, the owner's request starts the next generation; an outside
/// source only reads a verified result; an automatic one shares a verified
/// result, and otherwise starts only when the owner holds nothing, fewer
/// than [`MAX_AUTO_FAILURES`] attempts failed and the last failure is
/// [`RETRY_AFTER_FAILURE_MS`] old.
pub fn claim_rule(history: &KeyHistory<'_>, request: &ReserveRequest, now_ms: u64) -> ClaimRule {
    let provenance = request.source.provenance;
    if let Some(active) = history.active {
        if !active.repository.matches(&request.repository) {
            return ClaimRule::Refuse(ClaimRefusal::OtherRepository);
        }
        if provenance == Provenance::Owner
            && request.explicit_retry
            && active.state == AttemptState::Uncertain
        {
            return ClaimRule::Supersede(active.id);
        }
        return ClaimRule::Join(active.id);
    }
    let verified = history
        .latest
        .filter(|a| a.state == AttemptState::Verified && a.repository.matches(&request.repository));
    match provenance {
        Provenance::Owner => ClaimRule::Start,
        Provenance::Outside => verified
            .map_or(ClaimRule::Refuse(ClaimRefusal::OutsideSource), |a| {
                ClaimRule::Join(a.id)
            }),
        Provenance::Automatic => {
            if let Some(done) = verified {
                return ClaimRule::Join(done.id);
            }
            if history.held {
                return ClaimRule::Refuse(ClaimRefusal::HeldByOwner);
            }
            if history.failures >= MAX_AUTO_FAILURES {
                return ClaimRule::Refuse(ClaimRefusal::RetryLimit);
            }
            if let Some(failed) = history.latest.filter(|a| a.state == AttemptState::Failed) {
                let until_ms = failed
                    .settled_at_ms
                    .unwrap_or(failed.updated_at_ms)
                    .saturating_add(RETRY_AFTER_FAILURE_MS);
                if now_ms < until_ms {
                    return ClaimRule::Refuse(ClaimRefusal::CoolingDown { until_ms });
                }
            }
            ClaimRule::Start
        }
    }
}

/// Whose request carries an attempt now, from its sources still active:
/// the owner's when one of theirs is, else doppel's when one of its own is
/// and the owner does not hold the step. `None`: nothing does.
pub fn carrier(sources: &[AttemptSource], held: bool) -> Option<DecisionMode> {
    let active = |p: Provenance| {
        sources
            .iter()
            .any(|s| s.state == SourceState::Active && s.source.provenance == p)
    };
    if active(Provenance::Owner) {
        Some(DecisionMode::Owner)
    } else if active(Provenance::Automatic) && !held {
        Some(DecisionMode::Automatic)
    } else {
        None
    }
}

/// What the settings in force say about one source's request, rechecked
/// right before acting (the app reads them: stage, capability, pause,
/// budget, pace).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    /// It may run for this source now.
    Allowed,
    /// It would need the owner's click.
    NeedsOwner,
    /// Not now: switched off, paused, out of budget.
    Blocked,
}

/// What else is on the subject now, as the app read it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Overlap {
    #[default]
    Clear,
    /// Someone else is on it (an agent session working, the owner): follow
    /// that work.
    Covered(String),
    /// Something may be on it and nothing tells: wait until ownership is
    /// clear.
    Ambiguous(String),
}

/// Why an attempt does not launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// It is not waiting to start any more.
    NotReserved,
    /// The project points at another repository now.
    OtherRepository,
    /// Someone else is on it.
    Covered(String),
    /// Something may be on it.
    Ambiguous(String),
    /// The owner holds the step.
    HeldByOwner,
    /// It would need the owner's click now.
    NeedsOwner,
    /// The settings do not let it run now.
    NotAllowed,
    /// No source asks for it any more.
    NoSource,
}

impl StopReason {
    /// Waiting may clear it without anyone deciding anything.
    pub fn waits(&self) -> bool {
        matches!(self, Self::Ambiguous(_))
    }

    /// Code-made, for the attempt's note.
    pub fn note(&self) -> String {
        match self {
            Self::NotReserved => "it was no longer waiting to start".to_string(),
            Self::OtherRepository => "the project points at another repository now".to_string(),
            Self::Covered(by) => format!("{by} is on it"),
            Self::Ambiguous(why) => format!("waiting until it is clear who is on it: {why}"),
            Self::HeldByOwner => "you have this step".to_string(),
            Self::NeedsOwner => "it needs your click now".to_string(),
            Self::NotAllowed => "the settings do not let it run now".to_string(),
            Self::NoSource => "nothing asks for it any more".to_string(),
        }
    }
}

/// What [`launch_verdict`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchVerdict {
    /// Launch, carried by this mode's request.
    Go(DecisionMode),
    Stop(StopReason),
}

/// The last check before a reserved attempt launches, from the settings in
/// force now (`grant`, asked per source), what else is on the subject
/// (`overlap`) and the project's repository now.
///
/// Every active source is checked on its own. The owner's request, when
/// the settings still allow the action at all, launches whatever else is on
/// it. doppel's own needs its grant, no hold, and nobody else on the
/// subject: covered work is followed, ambiguous overlap waits. A source
/// from outside text never carries.
pub fn launch_verdict(
    attempt: &Attempt,
    sources: &[AttemptSource],
    repository: &Repository,
    overlap: &Overlap,
    held: bool,
    grant: impl Fn(&AttemptSource) -> Grant,
) -> LaunchVerdict {
    if attempt.state != AttemptState::Reserved {
        return LaunchVerdict::Stop(StopReason::NotReserved);
    }
    if !attempt.repository.matches(repository) {
        return LaunchVerdict::Stop(StopReason::OtherRepository);
    }
    let active: Vec<&AttemptSource> = sources
        .iter()
        .filter(|s| s.state == SourceState::Active)
        .collect();
    if active.is_empty() {
        return LaunchVerdict::Stop(StopReason::NoSource);
    }
    let allowed = |p: Provenance| {
        active
            .iter()
            .any(|s| s.source.provenance == p && grant(s) == Grant::Allowed)
    };
    if allowed(Provenance::Owner) {
        return LaunchVerdict::Go(DecisionMode::Owner);
    }
    match overlap {
        Overlap::Covered(by) => return LaunchVerdict::Stop(StopReason::Covered(by.clone())),
        Overlap::Ambiguous(why) => {
            return LaunchVerdict::Stop(StopReason::Ambiguous(why.clone()));
        }
        Overlap::Clear => {}
    }
    if allowed(Provenance::Automatic) {
        if held {
            return LaunchVerdict::Stop(StopReason::HeldByOwner);
        }
        return LaunchVerdict::Go(DecisionMode::Automatic);
    }
    let needs_owner = active
        .iter()
        .any(|s| s.source.provenance != Provenance::Outside && grant(s) == Grant::NeedsOwner);
    if needs_owner {
        LaunchVerdict::Stop(StopReason::NeedsOwner)
    } else {
        LaunchVerdict::Stop(StopReason::NotAllowed)
    }
}

/// What raum can see after a restart of an attempt's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation {
    /// Its result is there (a report recorded, a session started, a commit
    /// on the remote): adopt it.
    Succeeded { cost_micros: Option<u64> },
    /// It provably did not work, or can no longer deliver. Code-made.
    Failed(String),
    /// It is still at work where raum can see it (a session in tmux).
    Running,
    /// Someone else has the work now (the owner typed into it, another
    /// session claims it): follow it, credit nobody. Names who.
    TakenOver(String),
    /// Nothing tells.
    Unknown,
}

/// What recovery does with one attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryStep {
    /// Leave it as it is.
    Keep,
    /// Settle it.
    Settle {
        state: AttemptState,
        note: String,
        adopted: bool,
        cost_micros: Option<u64>,
    },
    /// Leave it to whoever took it over: cancelled, and held for the owner.
    Release { note: String },
}

/// What recovery does with `attempt`, from what is seen now. `repository`:
/// the project's repository now, `None` when it cannot be told (the
/// project is gone).
///
/// A reservation never launched is cancelled: nothing happened outside
/// SQLite, and nothing starts it again. A launched one is adopted when its
/// result is there, failed when it provably cannot deliver, left to whoever
/// took it over, followed while it visibly runs, and otherwise uncertain
/// until an observation or the owner settles it. One that now belongs to
/// another repository is cancelled: it is history there, never inherited.
pub fn recovery_step(
    attempt: &Attempt,
    repository: Option<&Repository>,
    observation: &Observation,
) -> RecoveryStep {
    let settle = |state, note: &str| RecoveryStep::Settle {
        state,
        note: note.to_string(),
        adopted: false,
        cost_micros: None,
    };
    match attempt.state {
        AttemptState::Reserved => settle(AttemptState::Cancelled, "raum stopped before it started"),
        AttemptState::Running | AttemptState::Uncertain => {
            if repository.is_some_and(|r| !attempt.repository.matches(r)) {
                return settle(
                    AttemptState::Cancelled,
                    "the project points at another repository now",
                );
            }
            match observation {
                Observation::Succeeded { cost_micros } => RecoveryStep::Settle {
                    state: AttemptState::Verified,
                    note: "its result was there after the restart".to_string(),
                    adopted: true,
                    cost_micros: *cost_micros,
                },
                Observation::Failed(why) => settle(AttemptState::Failed, why.as_str()),
                Observation::TakenOver(by) => RecoveryStep::Release {
                    note: format!("{by} took it over"),
                },
                Observation::Running => RecoveryStep::Keep,
                Observation::Unknown if attempt.state == AttemptState::Running => settle(
                    AttemptState::Uncertain,
                    "nothing shows whether it finished; it waits for a sign or for you",
                ),
                Observation::Unknown => RecoveryStep::Keep,
            }
        }
        AttemptState::Verified | AttemptState::Failed | AttemptState::Cancelled => {
            RecoveryStep::Keep
        }
    }
}

/// How an attempt is settled ([`DoppelStore::settle_attempt`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settlement {
    pub state: AttemptState,
    pub mode: DecisionMode,
    /// Code-made.
    pub note: Option<String>,
    pub cost_micros: Option<u64>,
    pub evidence: Evidence,
    /// Its result was found after a restart, not seen as it happened.
    pub adopted: bool,
}

impl Settlement {
    pub fn new(state: AttemptState, mode: DecisionMode) -> Self {
        Self {
            state,
            mode,
            ..Self::default()
        }
    }

    pub fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }

    pub fn cost(mut self, cost_micros: Option<u64>) -> Self {
        self.cost_micros = cost_micros;
        self
    }

    pub fn evidence(mut self, evidence: Evidence) -> Self {
        self.evidence = evidence;
        self
    }

    pub fn adopted(mut self, adopted: bool) -> Self {
        self.adopted = adopted;
        self
    }
}

/// What [`DoppelStore::settle_attempt`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// Settled as asked, with its receipt.
    Now(Box<Attempt>),
    /// Not from where it stands (it settled before, say); unchanged.
    Already(Box<Attempt>),
    /// No such attempt, or one this build does not rewrite.
    Missing,
}

/// What [`DoppelStore::begin_attempt`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Launched and committed: go ahead.
    Go(Box<Attempt>),
    /// Not launched: it is not reserved any more, or nothing carries it (it
    /// is cancelled then). As it stands now.
    Refused(Box<Attempt>),
    Missing,
}

/// One attempt a withdrawn source was linked to
/// ([`DoppelStore::cancel_source`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCancelled {
    /// As it stands now.
    pub attempt: Attempt,
    /// It was reserved and nothing else carries it: cancelled before it
    /// started.
    pub attempt_cancelled: bool,
    /// Another source still carries it.
    pub carried: bool,
}

impl DoppelStore {
    /// Reserve an attempt for `request`, or link its source to the one its
    /// key has ([`claim_rule`]), in one transaction: of requests for the
    /// same key at once, from any connection, exactly one gets
    /// [`Reservation::New`]. A refusal writes nothing.
    pub fn reserve_attempt(
        &self,
        slug: &str,
        request: &ReserveRequest,
        now_ms: u64,
    ) -> Result<Reservation, StoreError> {
        if let Some(why) = request.invalid() {
            return Ok(Reservation::Refused(ClaimRefusal::Invalid(why)));
        }
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let rows = key_rows(&tx, slug, &request.key)?;
            if rows.unreadable_active {
                return Ok(Reservation::Refused(ClaimRefusal::Unreadable));
            }
            let reservation = match claim_rule(&rows.history(), request, now_ms) {
                ClaimRule::Refuse(why) => return Ok(Reservation::Refused(why)),
                ClaimRule::Join(id) => {
                    let Some(attempt) = rows.attempts.iter().find(|a| a.id == id).cloned() else {
                        return Ok(Reservation::Refused(ClaimRefusal::Unreadable));
                    };
                    let linked = link_source(&tx, slug, id, &request.source, now_ms)?;
                    Reservation::Joined {
                        attempt: Box::new(attempt),
                        linked,
                    }
                }
                ClaimRule::Supersede(id) => {
                    if let Some(old) = rows.attempts.iter().find(|a| a.id == id) {
                        let mut old = old.clone();
                        let retried = Settlement::new(AttemptState::Failed, DecisionMode::Owner)
                            .note("you asked to try it again; its result stays unknown");
                        settle_in(&tx, slug, &mut old, &retried, now_ms)?;
                    }
                    let attempt = start_in(&tx, slug, request, rows.max_generation + 1, now_ms)?;
                    Reservation::New(Box::new(attempt))
                }
                ClaimRule::Start => {
                    let attempt = start_in(&tx, slug, request, rows.max_generation + 1, now_ms)?;
                    Reservation::New(Box::new(attempt))
                }
            };
            tx.commit()?;
            Ok(reservation)
        })?)
    }

    /// Launch reserved attempt `attempt_id`, right before anything leaves
    /// raum: in one transaction it is checked to be still reserved and
    /// carried ([`carrier`]: a source withdrawn or a hold placed meanwhile
    /// counts), marked running with `evidence`, and its one `launched`
    /// receipt written. Committed before the caller starts anything. Not
    /// carried any more: cancelled instead.
    pub fn begin_attempt(
        &self,
        slug: &str,
        attempt_id: i64,
        evidence: &Evidence,
        now_ms: u64,
    ) -> Result<Launch, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(mut attempt) = read_attempt(&tx, slug, attempt_id)? else {
                return Ok(Launch::Missing);
            };
            if attempt.action == AttemptAction::Other {
                return Ok(Launch::Missing);
            }
            if attempt.state != AttemptState::Reserved {
                return Ok(Launch::Refused(Box::new(attempt)));
            }
            let sources = read_sources(&tx, slug, attempt_id)?;
            let held = is_held(&tx, slug, &attempt.subject, attempt.action)?;
            let Some(mode) = carrier(&sources, held) else {
                let dropped = Settlement::new(AttemptState::Cancelled, DecisionMode::Automatic)
                    .note(StopReason::NoSource.note());
                settle_in(&tx, slug, &mut attempt, &dropped, now_ms)?;
                tx.commit()?;
                return Ok(Launch::Refused(Box::new(attempt)));
            };
            attempt.state = AttemptState::Running;
            attempt.launched_by = Some(mode);
            attempt.launched_at_ms = Some(now_ms);
            attempt.updated_at_ms = now_ms;
            attempt.evidence.merge(evidence);
            update_attempt(&tx, &attempt)?;
            let receipt = receipt_of(
                &attempt,
                format!("a{}:launch", attempt.id),
                mode,
                ReceiptEffect::Launched,
                now_ms,
            );
            insert_receipt(&tx, slug, &receipt)?;
            tx.commit()?;
            Ok(Launch::Go(Box::new(attempt)))
        })?)
    }

    /// Add what identifies an active attempt's work (a session id once it
    /// started, a commit once it is pushed). What it recorded first stays.
    /// `None`: no such active attempt.
    pub fn record_evidence(
        &self,
        slug: &str,
        attempt_id: i64,
        evidence: &Evidence,
        now_ms: u64,
    ) -> Result<Option<Attempt>, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(mut attempt) = read_attempt(&tx, slug, attempt_id)? else {
                return Ok(None);
            };
            if !attempt.state.is_active() || attempt.action == AttemptAction::Other {
                return Ok(None);
            }
            let before = attempt.evidence.clone();
            attempt.evidence.merge(evidence);
            if attempt.evidence != before {
                attempt.updated_at_ms = now_ms;
                update_attempt(&tx, &attempt)?;
                tx.commit()?;
            }
            Ok(Some(attempt))
        })?)
    }

    /// Settle attempt `attempt_id` as `settlement` says, with its receipt,
    /// in one transaction: reserved → cancelled or failed; running →
    /// verified, failed, uncertain or cancelled; uncertain → verified,
    /// failed or cancelled. A settled attempt never changes again
    /// ([`Settled::Already`]), so an observation, a guard and the owner
    /// settling it at once write one result and one cost.
    pub fn settle_attempt(
        &self,
        slug: &str,
        attempt_id: i64,
        settlement: &Settlement,
        now_ms: u64,
    ) -> Result<Settled, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(mut attempt) = read_attempt(&tx, slug, attempt_id)? else {
                return Ok(Settled::Missing);
            };
            if attempt.action == AttemptAction::Other {
                return Ok(Settled::Missing);
            }
            if !settle_in(&tx, slug, &mut attempt, settlement, now_ms)? {
                return Ok(Settled::Already(Box::new(attempt)));
            }
            tx.commit()?;
            Ok(Settled::Now(Box::new(attempt)))
        })?)
    }

    /// Withdraw source `reference` from every active attempt it is linked
    /// to, in one transaction. An attempt another source still carries
    /// goes on for that one; a reserved one nothing carries any more is
    /// cancelled before it starts. A running one nothing carries is left
    /// as it is (`carried: false`): what it already started is the caller's
    /// to stop, and its result stays evidence.
    pub fn cancel_source(
        &self,
        slug: &str,
        reference: &str,
        now_ms: u64,
    ) -> Result<Vec<SourceCancelled>, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let linked: Vec<(i64, i64, Option<String>)> = tx
                .prepare_cached(&format!(
                    "SELECT s.id, s.attempt_id, s.body FROM attempt_sources s
                     JOIN attempts a ON a.id = s.attempt_id
                     WHERE s.project = ?1 AND s.reference = ?2 AND s.state = 'active'
                       AND a.state IN {ACTIVE_STATES}
                     ORDER BY s.id"
                ))?
                .query_map(params![slug, reference], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get_ref(2)?.as_str().ok().map(str::to_owned),
                    ))
                })?
                .collect::<Result<_, _>>()?;
            let mut out = Vec::new();
            for (id, attempt_id, body) in linked {
                let mut source =
                    decode_source(id, attempt_id, body.as_deref()).unwrap_or_else(|| {
                        AttemptSource {
                            id,
                            attempt_id,
                            ..AttemptSource::default()
                        }
                    });
                source.state = SourceState::Cancelled;
                source.updated_at_ms = now_ms;
                update_source(&tx, &source)?;
                let Some(mut attempt) = read_attempt(&tx, slug, attempt_id)? else {
                    continue;
                };
                let sources = read_sources(&tx, slug, attempt_id)?;
                let held = is_held(&tx, slug, &attempt.subject, attempt.action)?;
                let carried = carrier(&sources, held).is_some();
                let mut attempt_cancelled = false;
                if !carried && attempt.state == AttemptState::Reserved {
                    let withdrawn =
                        Settlement::new(AttemptState::Cancelled, DecisionMode::Automatic)
                            .note("the request for it was withdrawn");
                    attempt_cancelled = settle_in(&tx, slug, &mut attempt, &withdrawn, now_ms)?;
                }
                out.push(SourceCancelled {
                    attempt,
                    attempt_cancelled,
                    carried,
                });
            }
            tx.commit()?;
            Ok(out)
        })?)
    }

    /// The owner declined `actions` on `subject` or took the work over: in
    /// one transaction every attempt of each (any target) is held, a
    /// reserved one cancelled, and where none exists yet a held, cancelled
    /// row records the decision. No automatic source starts them until
    /// [`Self::hand_back`]; a running one finishes, and its result stays
    /// evidence. Returns the attempts as they stand now.
    pub fn hold_for_owner(
        &self,
        slug: &str,
        repository: &Repository,
        subject: &str,
        actions: &[AttemptAction],
        why: &str,
        now_ms: u64,
    ) -> Result<Vec<Attempt>, StoreError> {
        if subject.trim().is_empty() || subject.len() > MAX_FIELD {
            return Ok(Vec::new());
        }
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let mut out = Vec::new();
            for &action in actions {
                if action == AttemptAction::Other {
                    continue;
                }
                let rows = attempts_where(
                    &tx,
                    "project = ?1 AND subject = ?2 AND action = ?3",
                    params![slug, subject, action.as_str()],
                )?;
                if rows.is_empty() {
                    let mut attempt = Attempt {
                        project: slug.to_string(),
                        repository: repository.clone(),
                        subject: subject.to_string(),
                        action,
                        generation: max_generation(
                            &tx,
                            slug,
                            &AttemptKey::new(subject, action, ""),
                        )? + 1,
                        state: AttemptState::Cancelled,
                        held: true,
                        note: Some(clip(why)),
                        created_at_ms: now_ms,
                        updated_at_ms: now_ms,
                        settled_at_ms: Some(now_ms),
                        ..Attempt::default()
                    };
                    insert_attempt(&tx, &mut attempt)?;
                    held_receipt(&tx, slug, &attempt, why, now_ms)?;
                    out.push(attempt);
                    continue;
                }
                for mut attempt in rows {
                    if attempt.held {
                        out.push(attempt);
                        continue;
                    }
                    if attempt.state == AttemptState::Reserved {
                        let declined =
                            Settlement::new(AttemptState::Cancelled, DecisionMode::Owner).note(why);
                        settle_in(&tx, slug, &mut attempt, &declined, now_ms)?;
                    }
                    attempt.held = true;
                    attempt.updated_at_ms = now_ms;
                    update_attempt(&tx, &attempt)?;
                    held_receipt(&tx, slug, &attempt, why, now_ms)?;
                    out.push(attempt);
                }
            }
            tx.commit()?;
            Ok(out)
        })?)
    }

    /// The owner hands `action` on `subject` back: automatic sources may
    /// start it again, within the settings in force. Returns how many
    /// attempts were held.
    pub fn hand_back(
        &self,
        slug: &str,
        subject: &str,
        action: AttemptAction,
        now_ms: u64,
    ) -> Result<usize, StoreError> {
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let rows = attempts_where(
                &tx,
                "project = ?1 AND subject = ?2 AND action = ?3 AND held = 1",
                params![slug, subject, action.as_str()],
            )?;
            for mut attempt in rows.iter().cloned() {
                attempt.held = false;
                attempt.updated_at_ms = now_ms;
                update_attempt(&tx, &attempt)?;
                let receipt = receipt_of(
                    &attempt,
                    format!("a{}:handed-back@{now_ms}", attempt.id),
                    DecisionMode::Owner,
                    ReceiptEffect::HandedBack,
                    now_ms,
                );
                insert_receipt(&tx, slug, &receipt)?;
            }
            // Held rows this build could not read stay held: nothing is
            // handed back that it cannot see.
            tx.commit()?;
            Ok(rows.len())
        })?)
    }

    /// Record a receipt the caller made about an attempt (a push, a merge
    /// it saw). `false`: one with this deduplication key exists already, or
    /// there is no such attempt in the project.
    pub fn record_receipt(
        &self,
        slug: &str,
        receipt: &NewReceipt,
        now_ms: u64,
    ) -> Result<bool, StoreError> {
        if receipt.dedup_key.trim().is_empty() || receipt.dedup_key.len() > MAX_FIELD {
            return Ok(false);
        }
        Ok(self.with_db(Some(slug), |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure_live(&tx, slug)?;
            let Some(attempt) = read_attempt(&tx, slug, receipt.attempt_id)? else {
                return Ok(false);
            };
            let mut row = receipt_of(
                &attempt,
                receipt.dedup_key.clone(),
                receipt.mode,
                receipt.effect,
                now_ms,
            );
            row.cost_micros = receipt.cost_micros;
            row.note = receipt.note.as_deref().map(clip);
            let written = insert_receipt(&tx, slug, &row)?;
            tx.commit()?;
            Ok(written)
        })?)
    }

    /// Settle `attempt` as recovery decided ([`recovery_step`]). Returns it
    /// as it stands after, `None` when nothing changed.
    pub fn recover_attempt(
        &self,
        slug: &str,
        attempt: &Attempt,
        step: &RecoveryStep,
        now_ms: u64,
    ) -> Result<Option<Attempt>, StoreError> {
        match step {
            RecoveryStep::Keep => Ok(None),
            RecoveryStep::Settle {
                state,
                note,
                adopted,
                cost_micros,
            } => {
                let settlement = Settlement::new(*state, DecisionMode::Recovery)
                    .note(note.clone())
                    .cost(*cost_micros)
                    .adopted(*adopted);
                Ok(
                    match self.settle_attempt(slug, attempt.id, &settlement, now_ms)? {
                        Settled::Now(after) => Some(*after),
                        Settled::Already(_) | Settled::Missing => None,
                    },
                )
            }
            RecoveryStep::Release { note } => {
                let released = Settlement::new(AttemptState::Cancelled, DecisionMode::Recovery)
                    .note(note.clone());
                let settled = self.settle_attempt(slug, attempt.id, &released, now_ms)?;
                self.hold_for_owner(
                    slug,
                    &attempt.repository,
                    &attempt.subject,
                    &[attempt.action],
                    note,
                    now_ms,
                )?;
                Ok(match settled {
                    Settled::Now(_) => self.attempt(slug, attempt.id),
                    Settled::Already(_) | Settled::Missing => None,
                })
            }
        }
    }

    /// Attempt `id` of the project, when it is there and readable.
    pub fn attempt(&self, slug: &str, id: i64) -> Option<Attempt> {
        self.read_or_empty(slug, |conn| {
            attempts_where(conn, "project = ?1 AND id = ?2", params![slug, id])
        })
        .pop()
    }

    /// Every attempt of `action` on `subject`, any target and generation,
    /// oldest first.
    pub fn attempts_of(&self, slug: &str, subject: &str, action: AttemptAction) -> Vec<Attempt> {
        self.read_or_empty(slug, |conn| {
            attempts_where(
                conn,
                "project = ?1 AND subject = ?2 AND action = ?3",
                params![slug, subject, action.as_str()],
            )
        })
    }

    /// The project's attempts that still hold their key, oldest first.
    pub fn active_attempts(&self, slug: &str) -> Vec<Attempt> {
        self.read_or_empty(slug, |conn| {
            attempts_where(
                conn,
                &format!("project = ?1 AND state IN {ACTIVE_STATES}"),
                params![slug],
            )
        })
    }

    /// Every project's attempts that still hold their key, oldest first:
    /// what recovery reconciles after a start.
    pub fn active_attempts_all(&self) -> Vec<Attempt> {
        self.with_db(None, |conn| {
            attempts_where(conn, &format!("state IN {ACTIVE_STATES}"), [])
        })
        .unwrap_or_else(|e| {
            warn!(error = %e, "doppel: reading active attempts failed");
            Vec::new()
        })
    }

    /// The sources linked to attempt `attempt_id`, oldest first.
    pub fn attempt_sources(&self, slug: &str, attempt_id: i64) -> Vec<AttemptSource> {
        self.read_or_empty(slug, |conn| read_sources(conn, slug, attempt_id))
    }

    /// Attempt `attempt_id`'s receipts, oldest first.
    pub fn attempt_receipts(&self, slug: &str, attempt_id: i64) -> Vec<ActionReceipt> {
        self.read_or_empty(slug, |conn| {
            receipts_where(
                conn,
                "project = ?1 AND attempt_id = ?2",
                params![slug, attempt_id],
            )
        })
    }

    /// The project's receipts written at or after `since_ms`, oldest first:
    /// what accounting counts.
    pub fn receipts_since(&self, slug: &str, since_ms: u64) -> Vec<ActionReceipt> {
        self.read_or_empty(slug, |conn| {
            receipts_where(
                conn,
                "project = ?1 AND at_ms >= ?2",
                params![slug, as_sql(since_ms)],
            )
        })
    }

    /// The owner holds `action` on `subject`. Unreadable counts as held:
    /// nothing automatic is risked over a row that cannot be read.
    pub fn is_held(&self, slug: &str, subject: &str, action: AttemptAction) -> bool {
        self.with_db(Some(slug), |conn| is_held(conn, slug, subject, action))
            .unwrap_or_else(|e| {
                warn!(project = slug, error = %e, "doppel: reading a hold failed");
                true
            })
    }
}

// ---- rows ------------------------------------------------------------------

fn as_sql(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// `text` cut to [`MAX_FIELD`] bytes on a character boundary.
fn clip(text: &str) -> String {
    let mut end = text.len().min(MAX_FIELD);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// What a key's rows say ([`KeyHistory`]), read inside the reservation's
/// transaction.
struct KeyRows {
    /// Every readable attempt of the key, oldest first.
    attempts: Vec<Attempt>,
    /// A row of an active state did not read.
    unreadable_active: bool,
    max_generation: u32,
    held: bool,
}

impl KeyRows {
    fn history(&self) -> KeyHistory<'_> {
        KeyHistory::from_attempts(&self.attempts, self.held)
    }
}

impl<'a> KeyHistory<'a> {
    /// Apply the same generation and retry rules in the picker and at reservation.
    pub fn from_attempts(attempts: impl IntoIterator<Item = &'a Attempt>, held: bool) -> Self {
        let mut result = Self {
            active: None,
            latest: None,
            failures: 0,
            held,
        };
        for a in attempts {
            if a.state.is_active() {
                result.active.get_or_insert(a);
            } else if result
                .latest
                .is_none_or(|last| (a.generation, a.id) > (last.generation, last.id))
            {
                result.latest = Some(a);
            }
            if a.state == AttemptState::Failed {
                result.failures = result.failures.saturating_add(1);
            }
        }
        result
    }
}

const KEY_CLAUSE: &str = "project = ?1 AND subject = ?2 AND action = ?3 AND target_rev = ?4";

fn key_rows(conn: &Connection, slug: &str, key: &AttemptKey) -> Result<KeyRows, DbError> {
    let attempts = attempts_where(
        conn,
        KEY_CLAUSE,
        params![slug, key.subject, key.action.as_str(), key.target],
    )?;
    let active_rows: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM attempts WHERE {KEY_CLAUSE} AND state IN {ACTIVE_STATES}"),
        params![slug, key.subject, key.action.as_str(), key.target],
        |r| r.get(0),
    )?;
    let readable_active = attempts.iter().filter(|a| a.state.is_active()).count();
    Ok(KeyRows {
        unreadable_active: usize::try_from(active_rows).unwrap_or(usize::MAX) > readable_active,
        max_generation: max_generation(conn, slug, key)?,
        held: is_held(conn, slug, &key.subject, key.action)?,
        attempts,
    })
}

fn max_generation(conn: &Connection, slug: &str, key: &AttemptKey) -> Result<u32, DbError> {
    let n: i64 = conn.query_row(
        &format!("SELECT COALESCE(MAX(generation), 0) FROM attempts WHERE {KEY_CLAUSE}"),
        params![slug, key.subject, key.action.as_str(), key.target],
        |r| r.get(0),
    )?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

fn is_held(
    conn: &Connection,
    slug: &str,
    subject: &str,
    action: AttemptAction,
) -> Result<bool, DbError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM attempts
           WHERE project = ?1 AND subject = ?2 AND action = ?3 AND held = 1)",
        params![slug, subject, action.as_str()],
        |r| r.get(0),
    )?)
}

/// Reserve the next generation of `request`'s key with its source linked.
fn start_in(
    tx: &Transaction<'_>,
    slug: &str,
    request: &ReserveRequest,
    generation: u32,
    now_ms: u64,
) -> Result<Attempt, DbError> {
    let mut attempt = Attempt {
        project: slug.to_string(),
        repository: request.repository.clone(),
        subject: request.key.subject.clone(),
        action: request.key.action,
        target: request.key.target.clone(),
        generation,
        state: AttemptState::Reserved,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        ..Attempt::default()
    };
    insert_attempt(tx, &mut attempt)?;
    link_source(tx, slug, attempt.id, &request.source, now_ms)?;
    Ok(attempt)
}

/// Whether an attempt may go from `from` to `to`.
fn settles(from: AttemptState, to: AttemptState) -> bool {
    use AttemptState as S;
    matches!(
        (from, to),
        (S::Reserved, S::Cancelled | S::Failed)
            | (
                S::Running,
                S::Verified | S::Failed | S::Uncertain | S::Cancelled
            )
            | (S::Uncertain, S::Verified | S::Failed | S::Cancelled)
    )
}

/// Settle `attempt` inside `tx` with its receipt. `false`: not from where
/// it stands; nothing written.
fn settle_in(
    tx: &Transaction<'_>,
    slug: &str,
    attempt: &mut Attempt,
    settlement: &Settlement,
    now_ms: u64,
) -> Result<bool, DbError> {
    if !settles(attempt.state, settlement.state) {
        return Ok(false);
    }
    attempt.state = settlement.state;
    attempt.updated_at_ms = now_ms;
    if let Some(note) = &settlement.note {
        attempt.note = Some(clip(note));
    }
    if settlement.cost_micros.is_some() {
        attempt.cost_micros = settlement.cost_micros;
    }
    attempt.evidence.merge(&settlement.evidence);
    if settlement.state.is_terminal() {
        attempt.settled_at_ms = Some(now_ms);
    }
    update_attempt(tx, attempt)?;
    let dedup_key = if settlement.state == AttemptState::Uncertain {
        format!("a{}:uncertain", attempt.id)
    } else {
        format!("a{}:settle", attempt.id)
    };
    let mut receipt = receipt_of(
        attempt,
        dedup_key,
        settlement.mode,
        ReceiptEffect::of(settlement.state),
        now_ms,
    );
    receipt.adopted = settlement.adopted;
    receipt.cost_micros = settlement.cost_micros;
    receipt.note.clone_from(&attempt.note);
    insert_receipt(tx, slug, &receipt)?;
    Ok(true)
}

fn held_receipt(
    tx: &Transaction<'_>,
    slug: &str,
    attempt: &Attempt,
    why: &str,
    now_ms: u64,
) -> Result<bool, DbError> {
    let mut receipt = receipt_of(
        attempt,
        format!("a{}:held@{now_ms}", attempt.id),
        DecisionMode::Owner,
        ReceiptEffect::Held,
        now_ms,
    );
    receipt.note = Some(clip(why));
    insert_receipt(tx, slug, &receipt)
}

fn receipt_of(
    attempt: &Attempt,
    dedup_key: String,
    mode: DecisionMode,
    effect: ReceiptEffect,
    now_ms: u64,
) -> ActionReceipt {
    ActionReceipt {
        id: 0,
        attempt_id: attempt.id,
        dedup_key,
        mode,
        effect,
        target: format!(
            "{} {}@{}",
            attempt.action.as_str(),
            attempt.subject,
            attempt.target
        ),
        adopted: false,
        at_ms: now_ms,
        cost_micros: None,
        note: None,
    }
}

/// Insert a receipt unless its deduplication key is taken. `true`: written.
fn insert_receipt(
    tx: &Transaction<'_>,
    slug: &str,
    receipt: &ActionReceipt,
) -> Result<bool, DbError> {
    let body = serde_json::to_string(receipt)?;
    let written = tx.execute(
        "INSERT INTO action_receipts (project, attempt_id, dedup_key, effect, at_ms, cost_micros, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT (project, dedup_key) DO NOTHING",
        params![
            slug,
            receipt.attempt_id,
            receipt.dedup_key,
            receipt.effect.as_str(),
            as_sql(receipt.at_ms),
            receipt.cost_micros.map(as_sql),
            body,
        ],
    )?;
    Ok(written == 1)
}

fn insert_attempt(tx: &Transaction<'_>, attempt: &mut Attempt) -> Result<(), DbError> {
    let body = serde_json::to_string(&*attempt)?;
    tx.execute(
        "INSERT INTO attempts (project, repository, subject, action, target_rev, generation,
            state, held, created_at_ms, updated_at_ms, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            attempt.project,
            attempt.repository.root,
            attempt.subject,
            attempt.action.as_str(),
            attempt.target,
            attempt.generation,
            attempt.state.as_str(),
            attempt.held,
            as_sql(attempt.created_at_ms),
            as_sql(attempt.updated_at_ms),
            body,
        ],
    )?;
    attempt.id = tx.last_insert_rowid();
    Ok(())
}

/// Rewrite an attempt's changing columns and its body. Its key, generation
/// and project stay as inserted.
fn update_attempt(tx: &Transaction<'_>, attempt: &Attempt) -> Result<(), DbError> {
    let body = serde_json::to_string(attempt)?;
    tx.execute(
        "UPDATE attempts SET state = ?2, held = ?3, updated_at_ms = ?4, body = ?5 WHERE id = ?1",
        params![
            attempt.id,
            attempt.state.as_str(),
            attempt.held,
            as_sql(attempt.updated_at_ms),
            body,
        ],
    )?;
    Ok(())
}

fn decode_attempt(id: i64, project: String, body: Option<&str>) -> Option<Attempt> {
    let mut attempt: Attempt = serde_json::from_str(body?).ok()?;
    attempt.id = id;
    attempt.project = project;
    Some(attempt)
}

fn read_attempt(conn: &Connection, slug: &str, id: i64) -> Result<Option<Attempt>, DbError> {
    Ok(attempts_where(conn, "project = ?1 AND id = ?2", params![slug, id])?.pop())
}

/// The attempts `clause` selects, oldest first; unreadable rows skipped.
fn attempts_where(
    conn: &Connection,
    clause: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Attempt>, DbError> {
    let rows: Vec<(i64, String, Option<String>)> = conn
        .prepare_cached(&format!(
            "SELECT id, project, body FROM attempts WHERE {clause} ORDER BY id"
        ))?
        .query_map(params, |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get_ref(2)?.as_str().ok().map(str::to_owned),
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut skipped = 0usize;
    let attempts: Vec<Attempt> = rows
        .into_iter()
        .filter_map(|(id, project, body)| {
            let attempt = decode_attempt(id, project, body.as_deref());
            skipped += usize::from(attempt.is_none());
            attempt
        })
        .collect();
    if skipped > 0 {
        warn!(skipped, "doppel: skipped unreadable attempts");
    }
    Ok(attempts)
}

fn decode_source(id: i64, attempt_id: i64, body: Option<&str>) -> Option<AttemptSource> {
    let mut source: AttemptSource = serde_json::from_str(body?).ok()?;
    source.id = id;
    source.attempt_id = attempt_id;
    Some(source)
}

fn read_sources(
    conn: &Connection,
    slug: &str,
    attempt_id: i64,
) -> Result<Vec<AttemptSource>, DbError> {
    let rows: Vec<(i64, Option<String>)> = conn
        .prepare_cached(
            "SELECT id, body FROM attempt_sources WHERE project = ?1 AND attempt_id = ?2
             ORDER BY id",
        )?
        .query_map(params![slug, attempt_id], |r| {
            Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, body)| decode_source(id, attempt_id, body.as_deref()))
        .collect())
}

/// Link `source` to attempt `attempt_id`. `true`: newly linked, or active
/// again after it was withdrawn. `false`: linked already, or the attempt
/// has [`MAX_SOURCES`] active sources.
fn link_source(
    tx: &Transaction<'_>,
    slug: &str,
    attempt_id: i64,
    source: &SourceRef,
    now_ms: u64,
) -> Result<bool, DbError> {
    let existing: Option<(i64, Option<String>)> = tx
        .query_row(
            "SELECT id, body FROM attempt_sources WHERE attempt_id = ?1 AND reference = ?2",
            params![attempt_id, source.reference],
            |r| Ok((r.get(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned))),
        )
        .optional()?;
    if let Some((id, body)) = existing {
        let Some(mut row) = decode_source(id, attempt_id, body.as_deref()) else {
            return Ok(false);
        };
        if row.state == SourceState::Active {
            return Ok(false);
        }
        row.source.clone_from(source);
        row.state = SourceState::Active;
        row.updated_at_ms = now_ms;
        update_source(tx, &row)?;
        return Ok(true);
    }
    let active: i64 = tx.query_row(
        "SELECT COUNT(*) FROM attempt_sources WHERE attempt_id = ?1 AND state = 'active'",
        [attempt_id],
        |r| r.get(0),
    )?;
    if usize::try_from(active).unwrap_or(usize::MAX) >= MAX_SOURCES {
        return Ok(false);
    }
    let row = AttemptSource {
        id: 0,
        attempt_id,
        source: source.clone(),
        state: SourceState::Active,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
    };
    tx.execute(
        "INSERT INTO attempt_sources (project, attempt_id, reference, state, created_at_ms,
            updated_at_ms, body)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            slug,
            attempt_id,
            row.source.reference,
            row.state.as_str(),
            as_sql(now_ms),
            as_sql(now_ms),
            serde_json::to_string(&row)?,
        ],
    )?;
    Ok(true)
}

fn update_source(tx: &Transaction<'_>, source: &AttemptSource) -> Result<(), DbError> {
    tx.execute(
        "UPDATE attempt_sources SET state = ?2, updated_at_ms = ?3, body = ?4 WHERE id = ?1",
        params![
            source.id,
            source.state.as_str(),
            as_sql(source.updated_at_ms),
            serde_json::to_string(source)?,
        ],
    )?;
    Ok(())
}

/// The receipts `clause` selects, oldest first; unreadable rows skipped.
fn receipts_where(
    conn: &Connection,
    clause: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<ActionReceipt>, DbError> {
    let rows: Vec<(i64, i64, Option<String>)> = conn
        .prepare_cached(&format!(
            "SELECT id, attempt_id, body FROM action_receipts WHERE {clause} ORDER BY id"
        ))?
        .query_map(params, |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get_ref(2)?.as_str().ok().map(str::to_owned),
            ))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, attempt_id, body)| {
            let mut receipt: ActionReceipt = serde_json::from_str(body.as_deref()?).ok()?;
            receipt.id = id;
            receipt.attempt_id = attempt_id;
            Some(receipt)
        })
        .collect())
}
