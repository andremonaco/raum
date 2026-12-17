//! Outcomes (C6): a result the owner delegated once ("Get raum 0.3.0 ready
//! for release by Friday"), kept as a set of checks until current evidence
//! proves every one of them, or the owner closes or cancels it.
//!
//! The one kind so far is release readiness. Only the owner's own words
//! open one: [`read_delegation`] is a small code grammar over the message,
//! never a model's reading. Pasted text, a reply to outside text or a
//! polite question waits for the owner's confirmation of the exact terms; a
//! reply on a duty, a promise, a question or a guessed focus opens nothing.
//! Accepting a result grants nothing: every step still passes the project's
//! stages, the budget and the pace ([`prepare_gate`]).
//!
//! Code establishes what counts as proof. The release process comes from the
//! project's own workflow ([`detect_process`]); the candidate is a
//! same-repository branch that process names ([`choose_candidate`]); the
//! version, the lockfile entry and the newest changelog heading are read at
//! the candidate's head ([`manifest_version`], [`lock_version`],
//! [`read_changelog`]); checks count only at that head, and only one that
//! passed proves anything ([`read_ci`]). Readiness is declared only when one
//! observation finds every required check satisfied at the candidate's
//! current head ([`reconcile`]); a new head withdraws it.
//!
//! Where the candidate proposes another version, doppel may prepare a
//! correction in an isolated worktree from that exact head
//! ([`correction_brief`], [`validate`]). It never touches the release
//! branch and never pushes, tags, merges or publishes: merging the release
//! pull request stays the owner's.
//!
//! The record is stored in the `outcomes`, `outcome_checks` and
//! `outcome_evidence` tables (`store/outcome.rs`). Everything here is pure:
//! no I/O and no clock.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::duty::{Actor, Budget, EvidenceSource};
use super::effects::{ProjectRef, parse_due};
use super::model::WorkKind;
use super::origin::Origin;
use super::policy::Verdict;
use super::secrets::redact_text;
use super::select::Candidate;
use super::situation::{Rung, day_label};
use crate::agent::AgentKind;
use crate::config::Autonomy;
use crate::usage::time::{MS_PER_DAY, local_day_label, parse_rfc3339_ms};

#[cfg(test)]
mod replay_tests;
#[cfg(test)]
pub(crate) mod testkit;
#[cfg(test)]
mod tests;

const MINUTE_MS: u64 = 60 * 1000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;

/// Live outcomes per project; accepting another is refused.
pub const MAX_LIVE_OUTCOMES: usize = 3;
/// When an outcome whose evidence did not change is read again.
pub const FOLLOW_UP_MS: u64 = 20 * MINUTE_MS;
/// While checks run at the candidate's head.
pub const CI_FOLLOW_UP_MS: u64 = 10 * MINUTE_MS;
/// A verified candidate is still read this often, until it merges or the
/// owner closes the goal.
pub const VERIFIED_FOLLOW_UP_MS: u64 = HOUR_MS;
/// A read that could not see: first retry, doubling, at most.
const BLIND_FIRST_MS: u64 = 15 * MINUTE_MS;
const BLIND_MAX_MS: u64 = 3 * HOUR_MS;
/// How long preparing a correction and its checks take at most, for the
/// deadline: an attempt later than this before it would miss it.
pub const PREPARE_ESTIMATE_MS: u64 = 2 * HOUR_MS;
/// The owner is reminded this long before the deadline, once.
pub const REMIND_BEFORE_MS: u64 = 4 * HOUR_MS;
/// Preparations per terms revision and candidate head.
pub const MAX_PREPARE_ATTEMPTS: u32 = 2;
/// Preparations per project in 24 hours.
pub const PREPARES_PER_DAY: u32 = 2;
/// A failed preparation is tried again after this.
const PREPARE_RETRY_MS: u64 = 2 * HOUR_MS;
/// A preparation with no commit after this has failed.
pub const PREPARE_WAIT_MS: u64 = 6 * HOUR_MS;
/// A step the budget or the pace holds back is tried again after this.
const BUDGET_DEFER_MS: u64 = HOUR_MS;
/// A step an agent's working session holds back is tried again after this.
const AGENT_DEFER_MS: u64 = 30 * MINUTE_MS;
/// A step another preparation holds back is tried again after this.
const BUSY_DEFER_MS: u64 = 10 * MINUTE_MS;
/// Questions remembered per outcome.
const MAX_ASKED: usize = 64;
/// Older preparations kept per outcome.
const MAX_RETIRED: usize = 8;
/// What the owner said, kept at most.
const MAX_SAID: usize = 240;
/// Agreed blockers, at most, and their length.
pub const MAX_BLOCKERS: usize = 5;
const MAX_BLOCKER_CHARS: usize = 120;
/// A line of evidence, at most.
const MAX_EVIDENCE_CHARS: usize = 240;

/// Why doppel prepares nothing on its own without an isolated worker; the
/// same words as `dispatch.rs`.
pub const NO_ISOLATED_WORKER: &str = "no installed agent can run a fix that cannot push";
/// Where doppel stops, said in every receipt and on the job.
pub const STOP_LINE: &str = "I stop at ready: merging it, tagging and publishing stay with you, and this gives me no new \
     permissions.";

// ---- the record --------------------------------------------------------

/// What kind of result. A row of a kind this build does not know loads as
/// [`OutcomeKind::Other`] and is never acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeKind {
    #[default]
    ReleaseReadiness,
    #[serde(other)]
    Other,
}

impl OutcomeKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReleaseReadiness => "release_readiness",
            Self::Other => "other",
        }
    }
}

/// Where an outcome stands. `accepted` through `verified` are live; a
/// verified one is still read until its candidate merges or closes or the
/// owner closes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeState {
    /// Recorded, nothing read yet.
    #[default]
    Accepted,
    /// doppel has the next step.
    Active,
    /// The next step is the owner's, an agent's, CI's or time's.
    Waiting,
    /// The owner paused it; its terms and work stay.
    Paused,
    /// Every required check holds at the candidate's current head.
    Verified,
    /// The candidate merged. `closure` says whether it was verified then.
    Done,
    /// The owner closed it. `closure` says whether it was verified then.
    Closed,
    /// The owner cancelled it.
    Cancelled,
}

impl OutcomeState {
    /// The live states, as stored.
    pub const LIVE: [Self; 5] = [
        Self::Accepted,
        Self::Active,
        Self::Waiting,
        Self::Paused,
        Self::Verified,
    ];

    #[must_use]
    pub fn is_live(self) -> bool {
        Self::LIVE.contains(&self)
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Active => "active",
            Self::Waiting => "waiting",
            Self::Paused => "paused",
            Self::Verified => "verified",
            Self::Done => "done",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// The owner's date: the calendar day they meant, and the instant it ends
/// in the local time it was said in. Kept as said: a restart, travel or a
/// later change of focus never moves it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Deadline {
    /// `YYYY-MM-DD`, local.
    pub date: String,
    /// The owner's words for it ("Friday").
    pub said: String,
    /// The end of that local day.
    pub due_ms: u64,
    /// The UTC offset in force when it was said, in minutes.
    pub utc_offset_minutes: i32,
}

/// Whose words a delegation is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageAuthor {
    /// The owner typed it.
    #[default]
    Typed,
    /// It looks pasted (`effects::looks_pasted`): not their own order.
    Pasted,
    /// It answers text written outside the project.
    ReplyToOutside,
    /// It replies on a duty: a reply never starts anything.
    DutyReply,
    /// The owner confirmed the exact terms with a click.
    Confirmed,
}

/// Where the outcome came from: the owner's message, as stored (redacted).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutcomeSource {
    /// The owner's message in the thread.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<u64>,
    pub origin: Origin,
    pub author: MessageAuthor,
    /// What they said, redacted, at most 240 characters.
    pub said: String,
    pub at_ms: u64,
}

/// How a project proposes a release, as code read it from the project's
/// own workflow (or the owner said it). Without it the requirements are
/// unknown, which is a blocker.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseProcess {
    /// Where it was read: a workflow path, or `you` for the owner.
    pub source: String,
    /// The branch the release pull request goes into.
    pub base: String,
    /// The release branch's name up to the version (`release/v`).
    pub branch_prefix: String,
    /// The release pull request's title up to the version.
    pub title_prefix: String,
    /// The manifest whose version is the release's.
    pub manifest: String,
    /// The lockfile whose entry follows the manifest, and that entry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lockfile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_package: Option<String>,
    /// The changelog whose newest heading names the release.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changelog: Option<String>,
}

impl ReleaseProcess {
    /// A pull request is a candidate of this process: a branch of the same
    /// repository whose name the process makes. Its title alone is never
    /// enough, and a branch from a fork never is.
    #[must_use]
    pub fn matches(&self, c: &ReleaseCandidate) -> bool {
        !c.cross_repository
            && !self.branch_prefix.is_empty()
            && c.head_ref.starts_with(&self.branch_prefix)
    }

    /// The branch the process makes for `version`.
    #[must_use]
    pub fn branch_for(&self, version: &str) -> String {
        format!("{}{version}", self.branch_prefix)
    }

    /// The files a release correction may change.
    #[must_use]
    pub fn files(&self) -> Vec<&str> {
        let mut files = vec![self.manifest.as_str()];
        files.extend(self.lockfile.as_deref());
        files.extend(self.changelog.as_deref());
        files
    }
}

/// What the owner asked for: one project's release of one version.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseTerms {
    /// The project's name as the chat says it.
    pub project: String,
    /// `0.3.0`, without a `v`.
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<ReleaseProcess>,
    /// Blockers the owner agreed on: each a required check only they settle.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blockers: Vec<String>,
}

/// One required check.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub enum CheckKey {
    /// One open release pull request, from the process, into its base.
    Candidate,
    /// The manifest's version at the candidate's head.
    Version,
    /// The lockfile's entry at the candidate's head.
    Lockfile,
    /// The changelog's newest heading at the candidate's head.
    Changelog,
    /// Every check at the candidate's head.
    Ci,
    /// An agreed blocker, from 1.
    Blocker(u32),
}

impl CheckKey {
    /// As stored: `candidate`, `version`, …, `blocker:2`.
    #[must_use]
    pub fn as_key(&self) -> String {
        match self {
            Self::Candidate => "candidate".into(),
            Self::Version => "version".into(),
            Self::Lockfile => "lockfile".into(),
            Self::Changelog => "changelog".into(),
            Self::Ci => "ci".into(),
            Self::Blocker(n) => format!("blocker:{n}"),
        }
    }

    #[must_use]
    pub fn parse(key: &str) -> Option<Self> {
        Some(match key {
            "candidate" => Self::Candidate,
            "version" => Self::Version,
            "lockfile" => Self::Lockfile,
            "changelog" => Self::Changelog,
            "ci" => Self::Ci,
            other => Self::Blocker(
                other
                    .strip_prefix("blocker:")?
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)?,
            ),
        })
    }

    /// Read at the candidate's head: proof only at the current one.
    #[must_use]
    pub fn at_head(&self) -> bool {
        !matches!(self, Self::Blocker(_))
    }

    /// One of the files a correction changes.
    #[must_use]
    pub fn in_files(&self) -> bool {
        matches!(self, Self::Version | Self::Lockfile | Self::Changelog)
    }
}

impl From<CheckKey> for String {
    fn from(key: CheckKey) -> Self {
        key.as_key()
    }
}

impl TryFrom<String> for CheckKey {
    type Error = String;

    fn try_from(key: String) -> Result<Self, Self::Error> {
        Self::parse(&key).ok_or_else(|| format!("unknown check `{key}`"))
    }
}

/// What the evidence says about a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// Not read, or the read could not see.
    #[default]
    Unknown,
    /// Someone or something is still on it (CI running, no pull request
    /// yet).
    Waiting,
    /// It cannot move without the owner.
    Blocked,
    /// Read, and it does not hold.
    Failed,
    /// Read, and it holds.
    Satisfied,
}

impl CheckStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Failed => "failed",
            Self::Satisfied => "satisfied",
        }
    }
}

/// One observation about a check: where it came from, the commit and the
/// terms it was judged against, and when.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckEvidence {
    pub source: EvidenceSource,
    /// The candidate's head it was read at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// The terms revision it was judged against.
    pub terms_revision: u32,
    pub observed_at_ms: u64,
    /// One code-made line.
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeCheck {
    pub key: CheckKey,
    #[serde(default)]
    pub status: CheckStatus,
    /// Who acts next on it.
    #[serde(default)]
    pub next_actor: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<CheckEvidence>,
    /// When its status or line last changed.
    #[serde(default)]
    pub changed_at_ms: u64,
}

impl OutcomeCheck {
    fn new(key: CheckKey, now_ms: u64) -> Self {
        Self {
            key,
            status: CheckStatus::Unknown,
            next_actor: Actor::Doppel,
            evidence: None,
            changed_at_ms: now_ms,
        }
    }
}

/// A pull request's state on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    #[default]
    Open,
    Merged,
    Closed,
}

/// The release pull request as code read it. Its body is never read:
/// anyone who can edit it could steer what doppel prepares.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReleaseCandidate {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub head_ref: String,
    pub head_sha: String,
    pub base_ref: String,
    pub state: PrState,
    pub draft: bool,
    /// From a fork: never a candidate.
    pub cross_repository: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_sha: Option<String>,
}

/// Where a prepared correction stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreparedState {
    /// Recorded before its worktree and session exist.
    #[default]
    Starting,
    /// Its session runs.
    Running,
    /// Committed, and code found it right against the target.
    Ready,
    /// Committed, and code found it wrong.
    Invalid,
    /// No usable commit: the session failed, ended without one, or the
    /// worktree went.
    Failed,
    /// The terms or the candidate's head changed: kept with its own target.
    Obsolete,
}

impl PreparedState {
    /// It may still produce a commit.
    #[must_use]
    pub fn in_flight(self) -> bool {
        matches!(self, Self::Starting | Self::Running)
    }
}

/// A correction prepared in isolation against one candidate head, for one
/// terms revision. raum never pushes it: it records no destination.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PreparedCorrection {
    /// The shared launch record, retained across restarts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<i64>,
    pub key: String,
    pub terms_revision: u32,
    /// The version it was prepared for.
    pub version: String,
    pub candidate: u64,
    /// The candidate's head it starts from.
    pub against_head: String,
    /// doppel's own branch: never the release branch.
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness: Option<AgentKind>,
    pub state: PreparedState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// What code found wrong, or why it failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    pub started_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at_ms: Option<u64>,
}

/// The proof readiness rests on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Verified {
    pub candidate: u64,
    pub head: String,
    pub terms_revision: u32,
    /// When every check first held at this head.
    pub at_ms: u64,
    /// The last observation that found them all holding.
    pub confirmed_at_ms: u64,
    /// Each check's line at that moment.
    pub lines: Vec<String>,
}

/// How an outcome ended.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Closure {
    /// The owner (closed, cancelled) or outside (the candidate merged).
    pub by: Actor,
    /// Every check held at the candidate's head at that moment.
    pub verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

/// What the owner is asked to decide. One at a time; each key is asked once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    /// The project's release process is unknown.
    #[default]
    ReleaseProcess,
    /// Several release pull requests are open.
    PickCandidate,
    /// The release pull request goes into another branch.
    WrongBase,
    /// The release pull request was closed without merging.
    CandidateClosed,
    /// May doppel prepare the correction (fixes wait for a click)?
    Prepare,
    /// doppel cannot prepare it: the owner changes the files.
    PrepareUnavailable,
    /// A prepared correction is ready to be applied by the owner.
    ApplyPrepared,
    /// Checks failed at the candidate's head.
    ChecksFailed,
    /// An agreed blocker is still open.
    Blocker,
    /// Ready: merging is the owner's.
    Ship,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Decision {
    pub key: String,
    pub kind: DecisionKind,
    pub text: String,
    /// The ⋯ or button actions that answer it (`prepare:<key>`, …).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    pub asked_at_ms: u64,
}

/// What happens next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// doppel reads the evidence again.
    #[default]
    Read,
    /// doppel prepares a correction: the picker's step.
    Prepare,
    /// doppel's correction is being prepared.
    WaitPrepared,
    /// Checks run at the candidate's head.
    WaitCi,
    /// An agent's session is working in the project.
    WaitAgent,
    /// The owner decides.
    Decide,
    /// Ready: merging is the owner's.
    Ship,
    /// Ended.
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NextStep {
    pub actor: Actor,
    pub step: StepKind,
    /// When doppel reads again or may act. Kept, with `blocker`, so an
    /// unchanged read neither spends nor asks again.
    pub due_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
}

/// One outcome, as stored (the whole record is the row's `body`; the
/// tables' other columns index it).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Outcome {
    pub id: String,
    pub kind: OutcomeKind,
    pub state: OutcomeState,
    /// The state a pause interrupted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused_from: Option<OutcomeState>,
    /// The terms' revision, from 1; each amendment adds one.
    pub revision: u32,
    pub terms: ReleaseTerms,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<Deadline>,
    pub source: OutcomeSource,
    pub checks: Vec<OutcomeCheck>,
    /// The candidate followed, as last read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<ReleaseCandidate>,
    /// The pull request the owner named, until it is read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepared: Option<PreparedCorrection>,
    /// Earlier preparations, each with its own target.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retired: Vec<PreparedCorrection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified: Option<Verified>,
    /// The date passed unverified. Never cleared by moving the date for the
    /// owner; only their amendment to a later date does.
    pub overdue: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missed_at_ms: Option<u64>,
    /// The reminder before the date was given.
    pub reminded: bool,
    pub next: NextStep,
    /// The question waiting for the owner.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<Decision>,
    /// Every question key asked, and when: none is asked twice.
    pub asked: BTreeMap<String, u64>,
    /// Preparations the owner allowed or declined, by key (bound to one
    /// terms revision and head: no standing authority).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub approved: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub declined: Vec<String>,
    /// Checks the owner took over: doppel reads them and does nothing about
    /// them until they hand them back, whatever its permissions become.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub held: BTreeSet<CheckKey>,
    /// Agreed blockers the owner settled, with the terms revision.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub resolved: BTreeMap<u32, u32>,
    /// Reads in a row that could not see.
    pub blind_reads: u32,
    /// The version the candidate's manifest said at the last read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen_version: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closure: Option<Closure>,
}

/// What accepting an outcome needs; the store gives it its id.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewOutcome {
    pub terms: DelegationTerms,
    pub process: Option<ReleaseProcess>,
    pub source: OutcomeSource,
}

impl NewOutcome {
    /// What the store indexes the live outcome under: `release:<version>`.
    #[must_use]
    pub fn target(&self) -> String {
        format!("release:{}", self.terms.version)
    }

    /// The record as first written: every required check unknown, read at
    /// once.
    #[must_use]
    pub fn into_outcome(self, id: String, now_ms: u64) -> Outcome {
        let mut source = self.source;
        source.said = clip(&redact_text(source.said.trim()), MAX_SAID);
        let mut outcome = Outcome {
            id,
            kind: OutcomeKind::ReleaseReadiness,
            state: OutcomeState::Accepted,
            revision: 1,
            terms: ReleaseTerms {
                project: self.terms.project_name,
                version: self.terms.version,
                process: self.process,
                blockers: Vec::new(),
            },
            due: self.terms.due,
            source,
            next: NextStep {
                actor: Actor::Doppel,
                step: StepKind::Read,
                due_ms: now_ms,
                blocker: None,
            },
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            ..Outcome::default()
        };
        sync_checks(&mut outcome, now_ms);
        outcome
    }
}

impl Outcome {
    /// `release:<version>`: one live outcome per project and target.
    #[must_use]
    pub fn target(&self) -> String {
        format!("release:{}", self.terms.version)
    }

    /// "raum 0.3.0 ready for release".
    #[must_use]
    pub fn title(&self) -> String {
        format!(
            "{} {} ready for release",
            self.terms.project, self.terms.version
        )
    }

    #[must_use]
    pub fn check(&self, key: &CheckKey) -> Option<&OutcomeCheck> {
        self.checks.iter().find(|c| &c.key == key)
    }

    /// The labels of the required checks that do not hold.
    #[must_use]
    pub fn unmet(&self) -> Vec<String> {
        self.checks
            .iter()
            .filter(|c| c.status != CheckStatus::Satisfied)
            .map(|c| label(self, &c.key))
            .collect()
    }

    /// Every preparation, the current one first.
    fn preparations(&self) -> impl Iterator<Item = &PreparedCorrection> {
        self.prepared.iter().chain(self.retired.iter().rev())
    }

    /// Sessions of doppel's preparations that may still run.
    #[must_use]
    pub fn sessions(&self) -> Vec<String> {
        self.preparations()
            .filter(|p| p.state.in_flight() || p.ended_at_ms.is_none())
            .filter_map(|p| p.session.clone())
            .collect()
    }
}

/// `o` and ten hex characters, from the project, the target and the time.
#[must_use]
pub fn outcome_id(project: &str, target: &str, now_ms: u64) -> String {
    let mut h = Sha256::new();
    for part in [project, target, &now_ms.to_string()] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    let hex = h.finalize().iter().take(5).fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("o{hex}")
}

/// The required checks of `terms`, in order.
#[must_use]
pub fn required_keys(terms: &ReleaseTerms) -> Vec<CheckKey> {
    let mut keys = vec![CheckKey::Candidate, CheckKey::Version];
    if let Some(process) = &terms.process {
        if process.lockfile.is_some() {
            keys.push(CheckKey::Lockfile);
        }
        if process.changelog.is_some() {
            keys.push(CheckKey::Changelog);
        }
    }
    keys.push(CheckKey::Ci);
    let blockers = u32::try_from(terms.blockers.len()).unwrap_or(u32::MAX);
    keys.extend((1..=blockers).map(CheckKey::Blocker));
    keys
}

/// Bring the checks in line with the terms: keep the ones still required,
/// add the new ones unknown, drop the rest.
fn sync_checks(o: &mut Outcome, now_ms: u64) {
    let keys = required_keys(&o.terms);
    let mut old = std::mem::take(&mut o.checks);
    o.checks = keys
        .into_iter()
        .map(|key| match old.iter().position(|c| c.key == key) {
            Some(at) => old.swap_remove(at),
            None => OutcomeCheck::new(key, now_ms),
        })
        .collect();
}

/// A check's name in a sentence.
#[must_use]
pub fn label(o: &Outcome, key: &CheckKey) -> String {
    let process = o.terms.process.as_ref();
    match key {
        CheckKey::Candidate => "the release pull request".into(),
        CheckKey::Version => match process {
            Some(p) => format!("the version in `{}`", p.manifest),
            None => "the version".into(),
        },
        CheckKey::Lockfile => match process.and_then(|p| p.lockfile.as_deref()) {
            Some(lock) => match process.and_then(|p| p.lock_package.as_deref()) {
                Some(package) => format!("the `{package}` entry in `{lock}`"),
                None => format!("`{lock}`"),
            },
            None => "the lockfile".into(),
        },
        CheckKey::Changelog => match process.and_then(|p| p.changelog.as_deref()) {
            Some(path) => format!("the newest heading of `{path}`"),
            None => "the changelog".into(),
        },
        CheckKey::Ci => "the checks".into(),
        CheckKey::Blocker(n) => (*n as usize)
            .checked_sub(1)
            .and_then(|i| o.terms.blockers.get(i))
            .map_or_else(|| format!("blocker {n}"), |b| format!("“{b}”")),
    }
}

// ---- small helpers -------------------------------------------------------

/// The first seven characters of a commit.
#[must_use]
pub fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn clip(text: &str, max: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        return one;
    }
    let mut out: String = one.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A branch name or path code may put into a command or a prompt.
#[must_use]
pub fn safe_ref(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with('/')
        && !s.starts_with('-')
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
}

/// A commit id.
#[must_use]
pub fn is_sha(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `0.3.0` from `v0.3.0`, `0.3.0.`, `(0.3.0)`; three numbers and an
/// optional pre-release, nothing else.
#[must_use]
pub fn version_token(word: &str) -> Option<String> {
    let w = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    let w = w
        .strip_prefix('v')
        .or_else(|| w.strip_prefix('V'))
        .unwrap_or(w);
    let (core, pre) = match w.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (w, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    let number = |p: &&str| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit());
    if parts.len() != 3 || !parts.iter().all(number) {
        return None;
    }
    if let Some(pre) = pre {
        let ok = !pre.is_empty()
            && pre.len() <= 20
            && pre.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
        if !ok {
            return None;
        }
    }
    Some(w.to_string())
}

// ---- delegation ----------------------------------------------------------

/// What code knows about a message that may delegate an outcome.
#[derive(Debug, Clone, Copy)]
pub struct DelegationInput<'a> {
    /// The owner's message as stored (already redacted).
    pub text: &'a str,
    pub author: MessageAuthor,
    /// The project the message was written in; `None` under `@all`.
    pub project: Option<&'a ProjectRef>,
    /// Every project doppel is on.
    pub projects: &'a [ProjectRef],
    pub now_ms: u64,
    pub utc_offset_minutes: i32,
}

/// The terms a delegation names, as an effect stores them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DelegationTerms {
    pub project_slug: String,
    pub project_name: String,
    /// `0.3.0`.
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due: Option<Deadline>,
    /// The owner's words, redacted.
    pub said: String,
}

/// Why a message is no delegation. Nothing is opened and nothing is
/// granted; the message goes on to the ingest as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotDelegation {
    /// It asks for no release readiness.
    NoRelease,
    /// A question ("do you handle releases?").
    Question,
    /// It says not to ("don't get 0.3.0 ready").
    Negated,
    /// A promise of the owner's own, or to someone else: its date stays
    /// with the promise.
    Promise,
    /// A reply on a duty never starts an outcome.
    DutyReply,
}

/// What is missing before doppel can take the result on: asked once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clarify {
    /// Several projects fit, or none was named where several are on.
    Project(Vec<String>),
    /// No version, or more than one.
    Version,
    /// A date code could not read, or one that has passed.
    Date(String),
}

impl Clarify {
    /// The one question, made by code.
    #[must_use]
    pub fn question(&self) -> String {
        match self {
            Self::Project(names) if names.is_empty() => {
                "Which project should I get ready? Start the message with @ and its name.".into()
            }
            Self::Project(names) => format!(
                "Which project should I get ready: {}? Start the message with @ and its name.",
                or_list(names)
            ),
            Self::Version => "Which version should the release be? Say it as 0.3.0.".into(),
            Self::Date(said) if said.is_empty() => {
                "By which day? Say a weekday or a date such as 2026-12-18.".into()
            }
            Self::Date(said) => format!(
                "I could not tell which day “{said}” is, or it has passed. Say a weekday or a \
                 date such as 2026-12-18."
            ),
        }
    }
}

/// What a message is, as an outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegationRead {
    NotOne(NotDelegation),
    /// The owner's own unambiguous order: accepted with a receipt.
    Accept(DelegationTerms),
    /// Proposed terms that wait for the owner's click on exactly them:
    /// pasted text, a reply to outside text, a polite question, or words
    /// that are not an order.
    Confirm(DelegationTerms),
    /// One thing is missing; nothing starts until the owner says it.
    Clarify(Clarify),
    /// A goal doppel cannot own yet: a concrete alternative, never an
    /// invented success criterion.
    Unsupported(String),
}

/// What an unsupported goal is told.
pub const UNSUPPORTED: &str = "So far I can own one kind of result: a release made ready, as in \
     “get raum 0.3.0 ready for release by Friday”. I can start this as a one-off task instead.";

const IMPERATIVES: [&str; 4] = ["get", "make", "prepare", "have"];
const RELEASE_PHRASES: [&str; 8] = [
    "ready for release",
    "ready to release",
    "release-ready",
    "release ready",
    "ready for the release",
    "ready for a release",
    "ready to ship",
    "ready for shipping",
];
const NEGATIONS: [&[&str]; 10] = [
    &["don't"],
    &["dont"],
    &["do", "not"],
    &["never"],
    &["no", "need"],
    &["stop"],
    &["cancel"],
    &["won't"],
    &["shouldn't"],
    &["needn't"],
];
const PROMISES: [&[&str]; 10] = [
    &["promised"],
    &["promise"],
    &["told"],
    &["owe"],
    &["i'll"],
    &["we'll"],
    &["i", "will"],
    &["we", "will"],
    &["i'm", "going", "to"],
    &["i", "am", "going", "to"],
];
const POLITE: [&[&str]; 4] = [
    &["can", "you"],
    &["could", "you"],
    &["would", "you"],
    &["will", "you"],
];
const INTERROGATIVES: [&str; 10] = [
    "do", "does", "did", "are", "is", "what", "when", "how", "why", "should",
];
/// Words a message may start with before what it asks.
const ADDRESS: [&str; 6] = ["doppel", "please", "hey", "hi", "ok", "okay"];

/// Read a message as a delegation, by code alone. Only the owner's typed
/// order ("Get raum 0.3.0 ready for release by Friday") or their click on
/// proposed terms is accepted; see [`DelegationRead`].
#[must_use]
pub fn read_delegation(input: &DelegationInput<'_>) -> DelegationRead {
    if input.author == MessageAuthor::DutyReply {
        return DelegationRead::NotOne(NotDelegation::DutyReply);
    }
    let text = input.text.replace(['’', '‘'], "'");
    let lower = text.to_lowercase();
    let original = words(&text);
    let all = words(&lower);
    let start = all
        .iter()
        .take_while(|w| w.starts_with('@') || ADDRESS.contains(&w.as_str()))
        .count();
    let body = &all[start..];
    let Some(first) = body.first() else {
        return DelegationRead::NotOne(NotDelegation::NoRelease);
    };
    let imperative = IMPERATIVES.contains(&first.as_str());
    let today = local_day(input.now_ms, input.utc_offset_minutes);
    let release = RELEASE_PHRASES.iter().any(|p| lower.contains(p))
        || (first == "prepare" && body.iter().any(|w| w == "release"));
    if !release {
        return if imperative && matches!(find_day(body, today), DayRead::Day { .. }) {
            DelegationRead::Unsupported(UNSUPPORTED.to_string())
        } else {
            DelegationRead::NotOne(NotDelegation::NoRelease)
        };
    }
    if NEGATIONS.iter().any(|n| has_phrase(body, n)) {
        return DelegationRead::NotOne(NotDelegation::Negated);
    }
    if PROMISES.iter().any(|p| has_phrase(body, p)) {
        return DelegationRead::NotOne(NotDelegation::Promise);
    }
    let polite = POLITE.iter().any(|p| starts_with_words(body, p));
    let asks = lower.trim_end().ends_with('?') || INTERROGATIVES.contains(&first.as_str());
    if asks && !polite {
        return DelegationRead::NotOne(NotDelegation::Question);
    }

    let versions: BTreeSet<String> = original[start..]
        .iter()
        .filter_map(|w| version_token(w))
        .collect();
    let version = match versions.len() {
        1 => versions.into_iter().next().unwrap_or_default(),
        _ => return DelegationRead::Clarify(Clarify::Version),
    };
    let project = match pick_project(input, &lower) {
        Ok(project) => project,
        Err(clarify) => return DelegationRead::Clarify(clarify),
    };
    let due = match find_day(body, today) {
        DayRead::None => None,
        DayRead::Unclear(said) => return DelegationRead::Clarify(Clarify::Date(said)),
        DayRead::Day { day, said } => {
            let date = local_day_label(day * MS_PER_DAY, 0);
            match parse_due(&date, input.utc_offset_minutes, input.now_ms) {
                Some(due_ms) => Some(Deadline {
                    date,
                    said,
                    due_ms,
                    utc_offset_minutes: input.utc_offset_minutes,
                }),
                None => return DelegationRead::Clarify(Clarify::Date(said)),
            }
        }
    };
    let terms = DelegationTerms {
        project_slug: project.slug.clone(),
        project_name: project.name.clone(),
        version,
        due,
        said: clip(&redact_text(input.text.trim()), MAX_SAID),
    };
    let own_order = match input.author {
        MessageAuthor::Confirmed => true,
        MessageAuthor::Typed => imperative && !polite,
        MessageAuthor::Pasted | MessageAuthor::ReplyToOutside | MessageAuthor::DutyReply => false,
    };
    if own_order {
        DelegationRead::Accept(terms)
    } else {
        DelegationRead::Confirm(terms)
    }
}

/// Whether an effect another reading of the same message produced (a task,
/// a focus, a promise) is this outcome again: it names the version or a
/// release. The turn keeps the outcome alone, so the same order never
/// starts twice.
#[must_use]
pub fn absorbs(terms: &DelegationTerms, text: &str) -> bool {
    let lower = text.to_lowercase();
    words(&lower).iter().any(|w| {
        w == "release" || w == "releases" || version_token(w).is_some_and(|v| v == terms.version)
    })
}

fn pick_project<'a>(input: &DelegationInput<'a>, lower: &str) -> Result<&'a ProjectRef, Clarify> {
    let mut named: Vec<&ProjectRef> = Vec::new();
    for p in input.projects {
        let said = |name: &str| {
            let name = name.trim().to_lowercase();
            !name.is_empty() && super::effects::said_in(lower, &name)
        };
        if (said(&p.name) || said(&p.slug)) && !named.iter().any(|n| n.slug == p.slug) {
            named.push(p);
        }
    }
    match named.as_slice() {
        [one] => Ok(*one),
        [] => match (input.project, input.projects) {
            (Some(here), _) => Ok(here),
            (None, [only]) => Ok(only),
            (None, all) => Err(Clarify::Project(
                all.iter().take(5).map(|p| p.name.clone()).collect(),
            )),
        },
        several => Err(Clarify::Project(
            several.iter().map(|p| p.name.clone()).collect(),
        )),
    }
}

/// The words of `text`, without the punctuation around them (a `'` inside
/// stays, so does what joins a version or a date).
fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '\'')
                .trim_end_matches('\'')
                .to_string()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

fn starts_with_words(words: &[String], phrase: &[&str]) -> bool {
    words.len() >= phrase.len() && words.iter().zip(phrase).all(|(a, b)| a == b)
}

fn has_phrase(words: &[String], phrase: &[&str]) -> bool {
    !phrase.is_empty()
        && words
            .windows(phrase.len())
            .any(|w| w.iter().zip(phrase).all(|(a, b)| a == b))
}

fn or_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

// ---- dates ----------------------------------------------------------------

enum DayRead {
    None,
    Day { day: i64, said: String },
    Unclear(String),
}

const WEEKDAYS: [[&str; 3]; 7] = [
    ["monday", "mon", "mon"],
    ["tuesday", "tue", "tues"],
    ["wednesday", "wed", "weds"],
    ["thursday", "thu", "thurs"],
    ["friday", "fri", "fri"],
    ["saturday", "sat", "sat"],
    ["sunday", "sun", "sun"],
];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const MONTH_LABELS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAY_LABELS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// The local day number (days since 1970-01-01) of `now_ms`.
fn local_day(now_ms: u64, offset_min: i32) -> i64 {
    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    (now + i64::from(offset_min) * 60_000).div_euclid(MS_PER_DAY)
}

/// 0 = Monday. 1970-01-01 was a Thursday.
fn weekday(day: i64) -> usize {
    usize::try_from((day + 3).rem_euclid(7)).unwrap_or(0)
}

fn weekday_of(word: &str) -> Option<usize> {
    WEEKDAYS.iter().position(|names| names.contains(&word))
}

fn month_of(word: &str) -> Option<u32> {
    let w = word.get(..3)?;
    let full_ok = word.len() == 3
        || [
            "january",
            "february",
            "march",
            "april",
            "may",
            "june",
            "july",
            "august",
            "september",
            "sept",
            "october",
            "november",
            "december",
        ]
        .contains(&word);
    let at = MONTHS.iter().position(|m| *m == w)?;
    full_ok.then(|| u32::try_from(at + 1).unwrap_or(1))
}

fn day_of_month(word: &str) -> Option<u32> {
    let digits = word
        .strip_suffix("st")
        .or_else(|| word.strip_suffix("nd"))
        .or_else(|| word.strip_suffix("rd"))
        .or_else(|| word.strip_suffix("th"))
        .unwrap_or(word);
    digits.parse().ok().filter(|d| (1..=31).contains(d))
}

/// The day number of a civil date, when it is one.
fn civil_day(year: i64, month: u32, day: u32) -> Option<i64> {
    let label = format!("{year:04}-{month:02}-{day:02}");
    let ms = parse_rfc3339_ms(&format!("{label}T00:00:00Z"))?;
    (local_day_label(ms, 0) == label).then(|| ms.div_euclid(MS_PER_DAY))
}

/// A date without a year: this year, or next year when it has passed.
fn upcoming(today: i64, month: u32, day: u32) -> Option<i64> {
    let year: i64 = local_day_label(today * MS_PER_DAY, 0)
        .get(..4)?
        .parse()
        .ok()?;
    let this = civil_day(year, month, day)?;
    if this >= today {
        Some(this)
    } else {
        civil_day(year + 1, month, day)
    }
}

/// A day at the start of `w`, and how many words it took.
fn read_day(w: &[String], today: i64) -> Option<(i64, usize)> {
    let first = w.first()?.as_str();
    let second = w.get(1).map(String::as_str);
    match first {
        "today" | "tonight" | "eod" => return Some((today, 1)),
        "tomorrow" => return Some((today + 1, 1)),
        _ => {}
    }
    if first == "next"
        && let Some(target) = second.and_then(weekday_of)
    {
        let ahead = (target + 7 - weekday(today)) % 7;
        let ahead = if ahead == 0 { 7 } else { ahead };
        return Some((today + i64::try_from(ahead).ok()?, 2));
    }
    if let Some(target) = weekday_of(first) {
        let ahead = (target + 7 - weekday(today)) % 7;
        return Some((today + i64::try_from(ahead).ok()?, 1));
    }
    if first.len() == 10 && first.as_bytes().get(4) == Some(&b'-') {
        let year = first.get(..4)?.parse().ok()?;
        let month = first.get(5..7)?.parse().ok()?;
        let day = first.get(8..10)?.parse().ok()?;
        return Some((civil_day(year, month, day)?, 1));
    }
    let with_year = |month: u32, day: u32, next: Option<&String>, used: usize| match next
        .and_then(|y| y.parse::<i64>().ok())
        .filter(|y| (2000..=2200).contains(y))
    {
        Some(year) => civil_day(year, month, day).map(|d| (d, used + 1)),
        None => upcoming(today, month, day).map(|d| (d, used)),
    };
    if let (Some(day), Some(month)) = (day_of_month(first), second.and_then(month_of)) {
        return with_year(month, day, w.get(2), 2);
    }
    if let (Some(month), Some(day)) = (month_of(first), second.and_then(day_of_month)) {
        return with_year(month, day, w.get(2), 2);
    }
    None
}

/// The deadline a message names: after `by` (or `until`), or a bare
/// "today"/"tomorrow".
fn find_day(words: &[String], today: i64) -> DayRead {
    for (i, w) in words.iter().enumerate() {
        if matches!(w.as_str(), "by" | "until" | "till") {
            let rest = &words[i + 1..];
            return match read_day(rest, today) {
                Some((day, used)) => DayRead::Day {
                    day,
                    said: rest[..used].join(" "),
                },
                None => {
                    DayRead::Unclear(rest.iter().take(3).cloned().collect::<Vec<_>>().join(" "))
                }
            };
        }
    }
    for (i, w) in words.iter().enumerate() {
        if matches!(w.as_str(), "today" | "tonight" | "tomorrow") {
            if let Some((day, used)) = read_day(&words[i..], today) {
                return DayRead::Day {
                    day,
                    said: words[i..i + used].join(" "),
                };
            }
        }
    }
    DayRead::None
}

/// "Fri 18 Dec", with the year when it is not `now_ms`'s: the owner's
/// calendar day as they said it, whatever the clock's offset is now.
#[must_use]
pub fn deadline_label(d: &Deadline, now_ms: u64) -> String {
    let parts: Vec<i64> = d.date.split('-').filter_map(|p| p.parse().ok()).collect();
    let [year, month, day] = parts.as_slice() else {
        return d.date.clone();
    };
    let Some(number) = u32::try_from(*month)
        .ok()
        .zip(u32::try_from(*day).ok())
        .and_then(|(m, dd)| civil_day(*year, m, dd))
    else {
        return d.date.clone();
    };
    let month_label = usize::try_from(*month - 1)
        .ok()
        .and_then(|m| MONTH_LABELS.get(m))
        .copied()
        .unwrap_or("");
    let this_year = local_day_label(i64::try_from(now_ms).unwrap_or(0), d.utc_offset_minutes);
    let mut out = format!("{} {day} {month_label}", WEEKDAY_LABELS[weekday(number)]);
    if this_year.get(..4) != d.date.get(..4) {
        let _ = write!(out, " {year}");
    }
    out
}

// ---- the receipt -----------------------------------------------------------

/// The receipt of an accepted outcome, written by code from the record:
/// the project, the result, the deadline, what is checked and where doppel
/// stops.
#[must_use]
pub fn receipt(o: &Outcome, now_ms: u64) -> String {
    let mut out = format!("I'll get {}", o.title());
    match &o.due {
        Some(d) => {
            let _ = write!(out, " by {} (end of day).", deadline_label(d, now_ms));
        }
        None => out.push('.'),
    }
    match scope(o) {
        Some(scope) => {
            let _ = write!(out, " I check {scope}.");
        }
        None => {
            let _ = write!(
                out,
                " I don't know yet how {} proposes a release, so which pull request is the \
                 candidate is the first thing I need from you.",
                o.terms.project
            );
        }
    }
    let _ = write!(out, " {STOP_LINE}");
    out
}

/// What is checked, in a sentence's middle; `None` while the process is
/// unknown.
#[must_use]
pub fn scope(o: &Outcome) -> Option<String> {
    let p = o.terms.process.as_ref()?;
    let mut parts = vec![format!("the release pull request into `{}`", p.base)];
    parts.extend(
        o.checks
            .iter()
            .filter(|c| c.key.in_files())
            .map(|c| label(o, &c.key)),
    );
    parts.push("every check at its newest commit".into());
    parts.extend(
        o.checks
            .iter()
            .filter(|c| matches!(c.key, CheckKey::Blocker(_)))
            .map(|c| label(o, &c.key)),
    );
    Some(and_list(&parts))
}

fn and_list(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

// ---- trusted readers -------------------------------------------------------

/// The release process a project's own workflow files (`(path, text)`)
/// describe, or `None`: then the requirements are unknown and the owner is
/// asked. Recognised by what the workflow itself does: it names the release
/// branch and title up to a templated version, the branch it targets, and
/// the files its commit adds.
#[must_use]
pub fn detect_process(
    workflows: &[(String, String)],
    default_branch: &str,
) -> Option<ReleaseProcess> {
    workflows
        .iter()
        .find_map(|(path, text)| detect_in(path, text, default_branch))
}

fn detect_in(path: &str, text: &str, default_branch: &str) -> Option<ReleaseProcess> {
    let templated = |prefix: &str| {
        text.contains(&format!("{prefix}$")) || text.contains(&format!("{prefix}{{{{"))
    };
    let title_prefix = ["chore(release): v", "chore(release): ", "chore: release v"]
        .into_iter()
        .find(|&p| templated(p))?;
    let branch_prefix = ["release/v", "release-v", "release/", "release-"]
        .into_iter()
        .find(|&p| templated(p))?;
    let unquote = |t: &'_ str| -> String {
        t.trim_matches(|c: char| matches!(c, '"' | '\'' | '\\' | '`'))
            .to_string()
    };
    let base = text
        .lines()
        .find_map(|line| {
            let mut tokens = line.split_whitespace();
            tokens.find(|t| *t == "--base")?;
            let token = unquote(tokens.next()?);
            safe_ref(&token).then_some(token)
        })
        .unwrap_or_else(|| default_branch.to_string());
    let added: Vec<String> = text
        .lines()
        .filter(|line| line.contains("git add"))
        .flat_map(str::split_whitespace)
        .map(unquote)
        .filter(|t| safe_ref(t))
        .collect();
    let named = |names: &[&str]| -> Option<String> {
        added
            .iter()
            .find(|t| names.contains(&file_name(t.as_str()).to_ascii_lowercase().as_str()))
            .cloned()
    };
    let manifest = named(&["cargo.toml", "package.json"][..])?;
    let lockfile = named(&["cargo.lock", "package-lock.json"][..]);
    let changelog = named(&["changelog.md"][..]);
    let lock_package = text.lines().find_map(|line| {
        if !line.contains("cargo update") {
            return None;
        }
        let mut tokens = line.split_whitespace();
        tokens.find(|t| *t == "-p" || *t == "--package")?;
        let name = unquote(tokens.next()?);
        safe_ref(&name).then_some(name)
    });
    Some(ReleaseProcess {
        source: path.to_string(),
        base,
        branch_prefix: branch_prefix.to_string(),
        title_prefix: title_prefix.to_string(),
        manifest,
        lockfile,
        lock_package,
        changelog,
    })
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// One pull request from `gh pr view`/`gh pr list --json number,url,title,
/// headRefName,headRefOid,baseRefName,state,isDraft,isCrossRepository,
/// mergeCommit`. `None` for anything code would not put into a command:
/// a branch with odd characters, a head that is not a commit id. A missing
/// `isCrossRepository` counts as a fork.
#[must_use]
pub fn parse_candidate(json: &Value) -> Option<ReleaseCandidate> {
    let text = |key: &str| {
        json.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let number = json.get("number")?.as_u64()?;
    let (head_ref, head_sha, base_ref) =
        (text("headRefName"), text("headRefOid"), text("baseRefName"));
    if !safe_ref(&head_ref) || !is_sha(&head_sha) || !safe_ref(&base_ref) {
        return None;
    }
    let state = match text("state").to_ascii_uppercase().as_str() {
        "OPEN" => PrState::Open,
        "MERGED" => PrState::Merged,
        "CLOSED" => PrState::Closed,
        _ => return None,
    };
    let url = Some(text("url"))
        .filter(|u| u.starts_with("https://"))
        .unwrap_or_default();
    Some(ReleaseCandidate {
        number,
        url,
        title: clip(&redact_text(&text("title")), 120),
        head_ref,
        head_sha,
        base_ref,
        state,
        draft: json
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        cross_repository: json
            .get("isCrossRepository")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        merge_sha: json
            .get("mergeCommit")
            .and_then(|m| m.get("oid"))
            .and_then(Value::as_str)
            .filter(|s| is_sha(s))
            .map(str::to_string),
    })
}

/// Every pull request of a `gh pr list --json …` answer that parses.
#[must_use]
pub fn parse_candidates(json: &Value) -> Vec<ReleaseCandidate> {
    json.as_array()
        .into_iter()
        .flatten()
        .filter_map(parse_candidate)
        .collect()
}

/// The version a manifest declares (`[package] version` of a `Cargo.toml`,
/// `version` of a `package.json`); `None` when it declares none it states
/// itself (a workspace-inherited one included).
#[must_use]
pub fn manifest_version(path: &str, text: &str) -> Option<String> {
    manifest_field(path, text, "version").and_then(|v| version_token(&v))
}

/// The package name a manifest declares.
#[must_use]
pub fn manifest_name(path: &str, text: &str) -> Option<String> {
    manifest_field(path, text, "name").filter(|n| safe_ref(n))
}

fn manifest_field(path: &str, text: &str, field: &str) -> Option<String> {
    if file_name(path).eq_ignore_ascii_case("package.json") {
        let json: Value = serde_json::from_str(text).ok()?;
        return json.get(field)?.as_str().map(str::to_string);
    }
    let doc: toml::Value = toml::from_str(text).ok()?;
    doc.get("package")?.get(field)?.as_str().map(str::to_string)
}

/// The version of `package`'s own entry in a lockfile: the `Cargo.lock`
/// entry without a `source` (a workspace member), or a `package-lock.json`'s
/// top `version`.
#[must_use]
pub fn lock_version(path: &str, text: &str, package: &str) -> Option<String> {
    if file_name(path).eq_ignore_ascii_case("package-lock.json") {
        let json: Value = serde_json::from_str(text).ok()?;
        return json.get("version")?.as_str().and_then(version_token);
    }
    let doc: toml::Value = toml::from_str(text).ok()?;
    doc.get("package")?
        .as_array()?
        .iter()
        .filter(|p| p.get("name").and_then(toml::Value::as_str) == Some(package))
        .find(|p| p.get("source").is_none())
        .and_then(|p| p.get("version")?.as_str())
        .and_then(version_token)
}

/// The version headings of a changelog, newest (topmost) first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangelogRead {
    /// There is no such file at that commit.
    pub missing: bool,
    pub versions: Vec<String>,
}

impl ChangelogRead {
    #[must_use]
    pub fn top(&self) -> Option<&str> {
        self.versions.first().map(String::as_str)
    }

    #[must_use]
    pub fn has(&self, version: &str) -> bool {
        self.versions.iter().any(|v| v == version)
    }
}

/// The version headings (`## [0.3.0](…) - date`, `## 0.3.0`, `## v0.3.0`)
/// of a changelog, in order; `Unreleased` and other headings are skipped.
/// `None` text: the file is missing.
#[must_use]
pub fn read_changelog(text: Option<&str>) -> ChangelogRead {
    let Some(text) = text else {
        return ChangelogRead {
            missing: true,
            versions: Vec::new(),
        };
    };
    let versions = text
        .lines()
        .filter_map(|line| {
            let rest = line.trim_start().strip_prefix("## ")?.trim_start();
            let rest = rest.strip_prefix('[').unwrap_or(rest);
            let token = rest
                .split(|c: char| c == ']' || c == '(' || c.is_whitespace())
                .next()?;
            version_token(token)
        })
        .collect();
    ChangelogRead {
        missing: false,
        versions,
    }
}

/// The checks at one commit, as `gh pr view <n> --json
/// headRefOid,statusCheckRollup` reports them. Skipped, neutral and stale
/// ones prove nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CiRead {
    /// The commit they ran at.
    pub head: String,
    pub passed: Vec<String>,
    pub failed: Vec<String>,
    pub pending: Vec<String>,
    /// Skipped, neutral or stale.
    pub neutral: Vec<String>,
    /// A link to one that failed, else to one that passed.
    pub url: Option<String>,
}

/// `None` when the answer names no commit or carries no list of checks:
/// an incomplete read is never "nothing failed".
#[must_use]
pub fn read_ci(json: &Value) -> Option<CiRead> {
    let head = json.get("headRefOid")?.as_str().filter(|s| is_sha(s))?;
    let rollup = json.get("statusCheckRollup")?.as_array()?;
    let mut ci = CiRead {
        head: head.to_string(),
        ..CiRead::default()
    };
    let mut fail_url = None;
    let mut pass_url = None;
    for check in rollup {
        let text = |key: &str| check.get(key).and_then(Value::as_str).unwrap_or_default();
        let (name, outcome, url) = if check.get("context").is_some() {
            (
                text("context"),
                text("state").to_ascii_uppercase(),
                text("targetUrl"),
            )
        } else {
            let status = text("status").to_ascii_uppercase();
            let outcome = if status == "COMPLETED" {
                text("conclusion").to_ascii_uppercase()
            } else {
                "PENDING".to_string()
            };
            (text("name"), outcome, text("detailsUrl"))
        };
        let name = clip(&redact_text(name), 60);
        let url = Some(url.to_string()).filter(|u| u.starts_with("https://"));
        match outcome.as_str() {
            "SUCCESS" => {
                ci.passed.push(name);
                pass_url = pass_url.or(url);
            }
            "NEUTRAL" | "SKIPPED" | "STALE" => ci.neutral.push(name),
            "PENDING" | "EXPECTED" | "QUEUED" | "IN_PROGRESS" | "WAITING" | "REQUESTED" | "" => {
                ci.pending.push(name);
            }
            _ => {
                ci.failed.push(name);
                fail_url = fail_url.or(url);
            }
        }
    }
    ci.url = fail_url.or(pass_url);
    Some(ci)
}

// ---- observing ---------------------------------------------------------------

/// What a read saw, or why it could not see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read<T> {
    Seen(T),
    Blind(String),
}

/// The release process's files, read at one commit of the candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesRead {
    pub head: String,
    /// The manifest's version; `Seen(None)`: it declares none, or is gone.
    pub manifest: Read<Option<String>>,
    /// The lockfile entry's version, when the process names a lockfile.
    pub lock: Option<Read<Option<String>>>,
    pub changelog: Option<Read<ChangelogRead>>,
}

/// A prepared correction's worktree, read by `git`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PreparedRead {
    /// The worktree's `HEAD`.
    pub head: String,
    /// Uncommitted changes, untracked files included.
    pub dirty: bool,
    /// The candidate's head is an ancestor of `head`.
    pub starts_from_candidate: bool,
    /// Files changed between the candidate's head and `head`.
    pub changed: Vec<String>,
    /// At `head`: the manifest's version, the lockfile entry's, the
    /// changelog's headings.
    pub manifest: Option<String>,
    pub lock: Option<String>,
    pub changelog: ChangelogRead,
    /// Its session no longer works (ended, idle, or gone).
    pub session_done: bool,
}

/// Everything one reconciliation looks at, read together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    pub at_ms: u64,
    /// Open pull requests (`gh pr list --state open`).
    pub open: Read<Vec<ReleaseCandidate>>,
    /// The pull request [`bound_number`] names, read by number.
    pub bound: Option<Read<ReleaseCandidate>>,
    /// At the head of the candidate [`choose_candidate`] settles on.
    pub files: Option<FilesRead>,
    pub ci: Option<Read<CiRead>>,
    /// The current preparation's worktree, while it is in flight.
    pub prepared: Option<Read<PreparedRead>>,
    /// An agent session of the project is working.
    pub agent_working: bool,
}

/// What the project's settings allow a correction now. A correction
/// changes code (Build) for a release (Release): both stages' limits hold
/// and the tighter wins; a later output never widens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Authority {
    pub prepare: Autonomy,
    /// Some installed harness can run a fix that cannot push.
    pub isolated_worker: bool,
}

impl Authority {
    /// From `cfg.fix_for(WorkStage::Release)` and
    /// `cfg.fix_for(WorkStage::Build)`.
    #[must_use]
    pub fn new(fix_release: Autonomy, fix_build: Autonomy, isolated_worker: bool) -> Self {
        Self {
            prepare: fix_release.min(fix_build),
            isolated_worker,
        }
    }

    /// From `policy::decide(Action::Fix, Subject::stages([Release, Build]))`:
    /// where only the missing isolated worker holds it, what it would be
    /// with one (the gate then says why it does not run). A deferred
    /// verdict is the gate's to hold (`PrepareContext::backing_off`).
    #[must_use]
    pub fn from_verdict(
        verdict: Verdict,
        with_worker: Option<Verdict>,
        isolated_worker: bool,
    ) -> Self {
        let prepare = match with_worker.filter(|_| !isolated_worker).unwrap_or(verdict) {
            Verdict::Unavailable => Autonomy::Off,
            Verdict::Owner => Autonomy::Ask,
            Verdict::Deferred | Verdict::Automatic => Autonomy::Auto,
        };
        Self {
            prepare,
            isolated_worker,
        }
    }
}

/// Which pull request is the candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// One open candidate into the expected base. `rebound_from`: the one
    /// followed before was closed and this is the single one open now.
    One {
        candidate: Box<ReleaseCandidate>,
        rebound_from: Option<u64>,
    },
    Merged(Box<ReleaseCandidate>),
    /// Closed without merging, and no single other candidate is open.
    Closed(Box<ReleaseCandidate>),
    Several(Vec<u64>),
    /// Candidates of the process into another branch: `(number, base)`.
    WrongBase(Vec<(u64, String)>),
    Missing,
    /// GitHub could not be read, or the process is unknown.
    Unknown(String),
}

/// What the process being unknown is called.
const NO_PROCESS: &str = "the release process is not known";

/// The pull request to read by number: the one followed, else the one the
/// owner named.
#[must_use]
pub fn bound_number(o: &Outcome) -> Option<u64> {
    o.candidate.as_ref().map(|c| c.number).or(o.chosen)
}

/// Settle on the candidate from what was read. Only branches of the
/// process count ([`ReleaseProcess::matches`]); a different pull request
/// never silently replaces the one followed while that one is still open.
#[must_use]
pub fn choose_candidate(
    o: &Outcome,
    open: &Read<Vec<ReleaseCandidate>>,
    bound: Option<&Read<ReleaseCandidate>>,
) -> Choice {
    let Some(process) = o.terms.process.as_ref() else {
        return Choice::Unknown(NO_PROCESS.to_string());
    };
    let open_on_base = |list: &[ReleaseCandidate], except: u64| -> Vec<ReleaseCandidate> {
        list.iter()
            .filter(|c| c.state == PrState::Open && c.number != except && process.matches(c))
            .filter(|c| c.base_ref == process.base)
            .cloned()
            .collect()
    };
    match bound {
        Some(Read::Blind(why)) => return Choice::Unknown(why.clone()),
        Some(Read::Seen(c)) => {
            return match c.state {
                PrState::Merged => Choice::Merged(Box::new(c.clone())),
                PrState::Open if process.matches(c) && c.base_ref == process.base => Choice::One {
                    candidate: Box::new(c.clone()),
                    rebound_from: None,
                },
                PrState::Open if process.matches(c) => {
                    Choice::WrongBase(vec![(c.number, c.base_ref.clone())])
                }
                PrState::Closed => {
                    let others = match open {
                        Read::Seen(list) => open_on_base(list.as_slice(), c.number),
                        Read::Blind(_) => Vec::new(),
                    };
                    match <[ReleaseCandidate; 1]>::try_from(others) {
                        Ok([only]) => Choice::One {
                            candidate: Box::new(only),
                            rebound_from: Some(c.number),
                        },
                        Err(_) => Choice::Closed(Box::new(c.clone())),
                    }
                }
                // Open, but no branch of the process: it is no candidate,
                // whoever named it.
                PrState::Open => choose_open(o, process, open),
            };
        }
        None => {}
    }
    choose_open(o, process, open)
}

fn choose_open(
    o: &Outcome,
    process: &ReleaseProcess,
    open: &Read<Vec<ReleaseCandidate>>,
) -> Choice {
    let list = match open {
        Read::Seen(list) => list,
        Read::Blind(why) => return Choice::Unknown(why.clone()),
    };
    let matching: Vec<&ReleaseCandidate> = list
        .iter()
        .filter(|c| c.state == PrState::Open && process.matches(c))
        .collect();
    let (on_base, off_base): (Vec<&ReleaseCandidate>, Vec<&ReleaseCandidate>) = matching
        .into_iter()
        .partition(|c| c.base_ref == process.base);
    let exact = process.branch_for(&o.terms.version);
    match on_base.as_slice() {
        [] if off_base.is_empty() => Choice::Missing,
        [] => Choice::WrongBase(
            off_base
                .iter()
                .map(|c| (c.number, c.base_ref.clone()))
                .collect(),
        ),
        [only] => Choice::One {
            candidate: Box::new((*only).clone()),
            rebound_from: None,
        },
        several => {
            let named: Vec<&&ReleaseCandidate> =
                several.iter().filter(|c| c.head_ref == exact).collect();
            match named.as_slice() {
                [only] => Choice::One {
                    candidate: Box::new((**only).clone()),
                    rebound_from: None,
                },
                _ => {
                    let mut numbers: Vec<u64> = several.iter().map(|c| c.number).collect();
                    numbers.sort_unstable();
                    Choice::Several(numbers)
                }
            }
        }
    }
}

/// A message an outcome owes the owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutcomeTell {
    pub outcome_id: String,
    pub text: String,
    /// The deadline is near or at risk: the one case that interrupts.
    pub urgent: bool,
    /// The question it asks, by key.
    pub decision: Option<String>,
}

/// What one reconciliation made of an outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reconciled {
    pub outcome: Outcome,
    pub tells: Vec<OutcomeTell>,
    pub changed: bool,
}

/// The step a correction would take now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrepareTarget {
    /// [`prepare_key`]: one per version and candidate head.
    pub key: String,
    pub candidate: u64,
    pub head: String,
    pub head_ref: String,
    /// The checks the correction changes.
    pub wrong: Vec<CheckKey>,
    /// The version the candidate proposes.
    pub found: Option<String>,
}

/// One per version and candidate head: a new date or new blockers keep a
/// correction and its approval; a new version or a new head never do.
#[must_use]
pub fn prepare_key(version: &str, head: &str) -> String {
    format!("prepare@{version}@{head}")
}

/// A correction is wanted: the candidate is open, every file check was read
/// at its head under the current terms, and one of them failed; nothing is
/// prepared or being prepared for that head already.
#[must_use]
pub fn needs_prepare(o: &Outcome) -> Option<PrepareTarget> {
    let c = o
        .candidate
        .as_ref()
        .filter(|c| c.state == PrState::Open && !c.draft)?;
    o.terms.process.as_ref()?;
    let files: Vec<&OutcomeCheck> = o.checks.iter().filter(|ch| ch.key.in_files()).collect();
    let read_here = |ch: &OutcomeCheck| {
        ch.evidence.as_ref().is_some_and(|e| {
            e.terms_revision == o.revision && e.revision.as_deref() == Some(c.head_sha.as_str())
        }) && matches!(ch.status, CheckStatus::Satisfied | CheckStatus::Failed)
    };
    if files.is_empty() || !files.iter().all(|&ch| read_here(ch)) {
        return None;
    }
    let wrong: Vec<CheckKey> = files
        .iter()
        .filter(|ch| ch.status == CheckStatus::Failed)
        .map(|ch| ch.key.clone())
        .collect();
    if wrong.is_empty() {
        return None;
    }
    let key = prepare_key(&o.terms.version, &c.head_sha);
    let busy = o.prepared.as_ref().is_some_and(|p| {
        p.key == key
            && matches!(
                p.state,
                PreparedState::Starting | PreparedState::Running | PreparedState::Ready
            )
    });
    (!busy).then(|| PrepareTarget {
        key,
        candidate: c.number,
        head: c.head_sha.clone(),
        head_ref: c.head_ref.clone(),
        wrong,
        found: o.seen_version.clone(),
    })
}

/// The owner keeps this correction: they took a file over, or said no to it.
fn owner_keeps(o: &Outcome, t: &PrepareTarget) -> bool {
    o.held.iter().any(CheckKey::in_files) || o.declined.contains(&t.key)
}

fn attempts(o: &Outcome, key: &str) -> u32 {
    let n = o.preparations().filter(|p| p.key == key).count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn last_failure(o: &Outcome, key: &str) -> Option<u64> {
    o.preparations()
        .filter(|p| {
            p.key == key && matches!(p.state, PreparedState::Failed | PreparedState::Invalid)
        })
        .filter_map(|p| p.ended_at_ms)
        .max()
}

/// Preparations started in the 24 hours before `now_ms`, in `outcomes`.
#[must_use]
pub fn prepares_since(outcomes: &[Outcome], now_ms: u64) -> u32 {
    let since = now_ms.saturating_sub(DAY_MS);
    let n = outcomes
        .iter()
        .flat_map(Outcome::preparations)
        .filter(|p| p.started_at_ms >= since)
        .count();
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A preparation of `outcomes` is in flight.
#[must_use]
pub fn preparing(outcomes: &[Outcome]) -> bool {
    outcomes
        .iter()
        .filter(|o| o.state.is_live())
        .filter_map(|o| o.prepared.as_ref())
        .any(|p| p.state.in_flight())
}

// ---- reconciling -------------------------------------------------------------

/// Compare every check with what was read, follow the preparation, decide
/// who acts next and when to look again. On acceptance, a relevant event
/// and each due follow-up; a paused or ended outcome is left alone. Pure:
/// the same outcome and observation give the same result, and a repeat
/// tells nothing new (each question and line is keyed and said once).
#[must_use]
pub fn reconcile(before: &Outcome, obs: &Observation, authority: Authority) -> Reconciled {
    let now = obs.at_ms;
    let mut o = before.clone();
    let mut tells = Vec::new();
    if !o.state.is_live()
        || o.state == OutcomeState::Paused
        || o.kind != OutcomeKind::ReleaseReadiness
    {
        return Reconciled {
            outcome: o,
            tells,
            changed: false,
        };
    }
    let choice = choose_candidate(&o, &obs.open, obs.bound.as_ref());
    let before_head = o.candidate.as_ref().map(|c| (c.number, c.head_sha.clone()));
    match &choice {
        Choice::One { candidate, .. } | Choice::Merged(candidate) | Choice::Closed(candidate) => {
            o.candidate = Some((**candidate).clone());
            o.chosen = None;
        }
        Choice::Several(_) | Choice::WrongBase(_) | Choice::Missing => o.candidate = None,
        Choice::Unknown(_) => {}
    }
    o.blind_reads = if matches!(choice, Choice::Unknown(_)) && o.terms.process.is_some() {
        o.blind_reads.saturating_add(1)
    } else {
        0
    };
    let after_head = o.candidate.as_ref().map(|c| (c.number, c.head_sha.clone()));
    let moved = before_head.is_some() && after_head.is_some() && before_head != after_head;
    if moved && let (Some(v), Some(c)) = (o.verified.take(), o.candidate.as_ref()) {
        let text = format!(
            "No longer ready: #{} changed from {} to {}. Its version, files and checks count \
             again only at the new commit.",
            c.number,
            short(&v.head),
            short(&c.head_sha)
        );
        tells.push(tell(&o, text, false, None));
    }
    if let Choice::One {
        candidate,
        rebound_from: Some(old),
    } = &choice
    {
        let key = format!("rebound@{old}@{}", candidate.number);
        if let std::collections::btree_map::Entry::Vacant(slot) = o.asked.entry(key) {
            slot.insert(now);
            let text = format!(
                "#{old} was closed; #{} (`{}`) is the release pull request now, and I read it \
                 from scratch.",
                candidate.number, candidate.head_ref
            );
            tells.push(tell(&o, text, false, None));
        }
    }
    judge_candidate(&mut o, &choice, now);

    if let Choice::Merged(c) = &choice {
        let verified = o
            .verified
            .as_ref()
            .is_some_and(|v| v.head == c.head_sha && v.terms_revision == o.revision);
        let text = if verified {
            format!(
                "#{} was merged at {}, the commit I had verified: {} is done.",
                c.number,
                short(&c.head_sha),
                o.title()
            )
        } else {
            format!(
                "#{} was merged before every check held at its last commit (still open: {}), \
                 so I end {} as not verified.",
                c.number,
                and_list(&o.unmet()),
                o.title()
            )
        };
        o.state = OutcomeState::Done;
        o.closed_at_ms = Some(now);
        o.closure = Some(Closure {
            by: Actor::Outside,
            verified,
            candidate: Some(c.number),
            head: Some(c.head_sha.clone()),
        });
        o.pending = None;
        retire_prepared(&mut o);
        o.next = NextStep {
            actor: Actor::Developer,
            step: StepKind::Nothing,
            due_ms: now,
            blocker: None,
        };
        tells.push(tell(&o, text, false, None));
        return finish(before, o, tells, now);
    }

    match &choice {
        Choice::One { candidate, .. } => {
            let head = candidate.head_sha.clone();
            judge_files(&mut o, &head, obs.files.as_ref(), now);
            judge_ci(&mut o, &head, obs.ci.as_ref(), obs.agent_working, now);
        }
        // What was seen stays to be shown; it proves nothing now.
        Choice::Unknown(_) if o.terms.process.is_some() => {}
        _ => clear_head_checks(&mut o, "there is no release pull request to read", now),
    }
    judge_blockers(&mut o, now);
    follow_prepared(&mut o, obs, &mut tells, now);

    let open_head = match &choice {
        Choice::One { candidate, .. } if !candidate.draft => Some(candidate.head_sha.clone()),
        _ => None,
    };
    let number = o.candidate.as_ref().map_or(0, |c| c.number);
    match open_head.filter(|h| all_hold(&o, h, now)) {
        Some(head) => {
            let lines: Vec<String> = o
                .checks
                .iter()
                .filter_map(|c| c.evidence.as_ref().map(|e| e.text.clone()))
                .collect();
            let revision = o.revision;
            match &mut o.verified {
                Some(v) if v.head == head && v.terms_revision == revision => {
                    v.confirmed_at_ms = now;
                    v.lines = lines;
                }
                _ => {
                    o.verified = Some(Verified {
                        candidate: number,
                        head,
                        terms_revision: revision,
                        at_ms: now,
                        confirmed_at_ms: now,
                        lines,
                    });
                }
            }
        }
        // A read that could not see withdraws nothing, and proves nothing.
        None => {
            if !matches!(choice, Choice::Unknown(_))
                && let Some(v) = o.verified.take()
            {
                let key = format!("withdrawn@r{}@{}", o.revision, short(&v.head));
                if let std::collections::btree_map::Entry::Vacant(slot) = o.asked.entry(key) {
                    slot.insert(now);
                    let open: Vec<String> = o
                        .checks
                        .iter()
                        .filter(|c| c.status != CheckStatus::Satisfied)
                        .map(|c| label(&o, &c.key))
                        .collect();
                    let text = format!(
                        "No longer ready: {} at {} no longer hold.",
                        and_list(&open),
                        short(&v.head)
                    );
                    tells.push(tell(&o, text, false, None));
                }
            }
        }
    }

    let needed = needed_decision(&o, &choice, authority, obs.agent_working);
    decide(&mut o, needed, &mut tells, now);
    plan_next(&mut o, &choice, authority, obs.agent_working, now);
    watch_deadline(&mut o, &mut tells, now);
    finish(before, o, tells, now)
}

fn finish(before: &Outcome, mut o: Outcome, tells: Vec<OutcomeTell>, now: u64) -> Reconciled {
    let changed = o != *before;
    if changed {
        o.updated_at_ms = now.max(before.updated_at_ms);
    }
    Reconciled {
        outcome: o,
        tells,
        changed,
    }
}

fn tell(o: &Outcome, text: String, urgent: bool, decision: Option<String>) -> OutcomeTell {
    OutcomeTell {
        outcome_id: o.id.clone(),
        text,
        urgent,
        decision,
    }
}

/// Every required check holds on evidence read now, under the current
/// terms, and those read at a head were read at `head`.
fn all_hold(o: &Outcome, head: &str, now: u64) -> bool {
    !o.checks.is_empty()
        && o.checks.iter().all(|c| {
            c.status == CheckStatus::Satisfied
                && c.evidence.as_ref().is_some_and(|e| {
                    e.terms_revision == o.revision
                        && e.observed_at_ms == now
                        && (!c.key.at_head() || e.revision.as_deref() == Some(head))
                })
        })
}

struct Judged {
    status: CheckStatus,
    actor: Actor,
    source: EvidenceSource,
    text: String,
    url: Option<String>,
    head: Option<String>,
}

impl Judged {
    fn new(
        status: CheckStatus,
        actor: Actor,
        source: EvidenceSource,
        text: String,
        head: Option<&str>,
    ) -> Self {
        Self {
            status,
            actor,
            source,
            text,
            url: None,
            head: head.map(str::to_string),
        }
    }

    fn linked(mut self, url: Option<&str>) -> Self {
        self.url = url.filter(|u| !u.is_empty()).map(str::to_string);
        self
    }
}

fn judge(o: &mut Outcome, key: &CheckKey, j: Judged, now: u64) {
    let revision = o.revision;
    let held = o.held.contains(key);
    let Some(check) = o.checks.iter_mut().find(|c| &c.key == key) else {
        return;
    };
    let text = clip(&j.text, MAX_EVIDENCE_CHARS);
    let same = check.status == j.status && check.evidence.as_ref().is_some_and(|e| e.text == text);
    if !same {
        check.changed_at_ms = now;
    }
    check.status = j.status;
    check.next_actor = if held { Actor::Developer } else { j.actor };
    check.evidence = Some(CheckEvidence {
        source: j.source,
        revision: j.head,
        terms_revision: revision,
        observed_at_ms: now,
        text,
        url: j.url,
    });
}

fn judge_candidate(o: &mut Outcome, choice: &Choice, now: u64) {
    use CheckStatus as S;
    use EvidenceSource::PullRequest as Pr;
    let base = o
        .terms
        .process
        .as_ref()
        .map(|p| p.base.clone())
        .unwrap_or_default();
    let j = match choice {
        Choice::One { candidate: c, .. } if c.draft => Judged::new(
            S::Waiting,
            Actor::Developer,
            Pr,
            format!("#{} is a draft", c.number),
            Some(c.head_sha.as_str()),
        )
        .linked(Some(c.url.as_str())),
        Choice::One { candidate: c, .. } => Judged::new(
            S::Satisfied,
            Actor::Outside,
            Pr,
            format!(
                "#{} (`{}` into `{}`) is open at {}",
                c.number,
                c.head_ref,
                c.base_ref,
                short(&c.head_sha)
            ),
            Some(c.head_sha.as_str()),
        )
        .linked(Some(c.url.as_str())),
        Choice::Merged(c) => Judged::new(
            S::Satisfied,
            Actor::Outside,
            Pr,
            format!("#{} was merged", c.number),
            Some(c.head_sha.as_str()),
        )
        .linked(Some(c.url.as_str())),
        Choice::Closed(c) => Judged::new(
            S::Blocked,
            Actor::Developer,
            Pr,
            format!("#{} was closed without merging", c.number),
            Some(c.head_sha.as_str()),
        )
        .linked(Some(c.url.as_str())),
        Choice::Several(numbers) => Judged::new(
            S::Blocked,
            Actor::Developer,
            Pr,
            format!(
                "several release pull requests are open: {}",
                hash_list(numbers)
            ),
            None,
        ),
        Choice::WrongBase(list) => Judged::new(
            S::Failed,
            Actor::Developer,
            Pr,
            list.iter()
                .map(|(n, b)| format!("#{n} goes into `{b}`, not `{base}`"))
                .collect::<Vec<_>>()
                .join("; "),
            None,
        ),
        Choice::Missing => Judged::new(
            S::Waiting,
            Actor::Outside,
            Pr,
            "no release pull request is open yet".to_string(),
            None,
        ),
        Choice::Unknown(_) if o.terms.process.is_none() => Judged::new(
            S::Blocked,
            Actor::Developer,
            EvidenceSource::Code,
            format!("I don't know how {} proposes a release", o.terms.project),
            None,
        ),
        Choice::Unknown(why) => Judged::new(
            S::Unknown,
            Actor::Doppel,
            EvidenceSource::Code,
            format!("could not read GitHub: {}", clip(why, 120)),
            None,
        ),
    };
    judge(o, &CheckKey::Candidate, j, now);
}

fn hash_list(numbers: &[u64]) -> String {
    and_list(&numbers.iter().map(|n| format!("#{n}")).collect::<Vec<_>>())
}

fn clear_head_checks(o: &mut Outcome, text: &str, now: u64) {
    let keys: Vec<CheckKey> = o
        .checks
        .iter()
        .map(|c| c.key.clone())
        .filter(|k| k.at_head() && *k != CheckKey::Candidate)
        .collect();
    for key in keys {
        let j = Judged::new(
            CheckStatus::Unknown,
            Actor::Doppel,
            EvidenceSource::Code,
            text.to_string(),
            None,
        );
        judge(o, &key, j, now);
    }
}

fn version_judged(
    path: &str,
    read: Option<&Read<Option<String>>>,
    version: &str,
    head: &str,
    entry: &str,
) -> Judged {
    use CheckStatus as S;
    let s = short(head);
    let (status, text) = match read {
        None => (S::Unknown, format!("`{path}` is not read at {s} yet")),
        Some(Read::Blind(why)) => (
            S::Unknown,
            format!("could not read `{path}` at {s}: {}", clip(why, 120)),
        ),
        Some(Read::Seen(None)) => (
            S::Failed,
            format!("`{path}` names no version{entry} at {s}"),
        ),
        Some(Read::Seen(Some(v))) if v == version => {
            (S::Satisfied, format!("`{path}` says {v}{entry} at {s}"))
        }
        Some(Read::Seen(Some(v))) => (
            S::Failed,
            format!("`{path}` says {v}{entry} at {s}, not {version}"),
        ),
    };
    Judged::new(
        status,
        Actor::Doppel,
        EvidenceSource::Code,
        text,
        Some(head),
    )
}

fn changelog_judged(
    path: &str,
    read: Option<&Read<ChangelogRead>>,
    version: &str,
    head: &str,
) -> Judged {
    use CheckStatus as S;
    let s = short(head);
    let (status, text) = match read {
        None => (S::Unknown, format!("`{path}` is not read at {s} yet")),
        Some(Read::Blind(why)) => (
            S::Unknown,
            format!("could not read `{path}` at {s}: {}", clip(why, 120)),
        ),
        Some(Read::Seen(c)) if c.missing => (S::Failed, format!("`{path}` does not exist at {s}")),
        Some(Read::Seen(c)) if c.top() == Some(version) => (
            S::Satisfied,
            format!("`{path}` starts with {version} at {s}"),
        ),
        Some(Read::Seen(c)) if c.has(version) => (
            S::Failed,
            format!(
                "`{path}` has {version}, but its newest heading is {} at {s}",
                c.top().unwrap_or("none")
            ),
        ),
        Some(Read::Seen(c)) => (
            S::Failed,
            format!(
                "`{path}` has no heading for {version} at {s}; the newest is {}",
                c.top().unwrap_or("none")
            ),
        ),
    };
    Judged::new(
        status,
        Actor::Doppel,
        EvidenceSource::Code,
        text,
        Some(head),
    )
}

fn judge_files(o: &mut Outcome, head: &str, files: Option<&FilesRead>, now: u64) {
    let Some(process) = o.terms.process.clone() else {
        return;
    };
    let version = o.terms.version.clone();
    let files = files.filter(|f| f.head == head);
    let manifest = files.map(|f| &f.manifest);
    if let Some(Read::Seen(found)) = manifest {
        o.seen_version.clone_from(found);
    }
    let j = version_judged(&process.manifest, manifest, &version, head, "");
    judge(o, &CheckKey::Version, j, now);
    if let Some(lock) = &process.lockfile {
        let j = match &process.lock_package {
            Some(package) => version_judged(
                lock,
                files.and_then(|f| f.lock.as_ref()),
                &version,
                head,
                &format!(" for `{package}`"),
            ),
            None => Judged::new(
                CheckStatus::Unknown,
                Actor::Developer,
                EvidenceSource::Code,
                format!("which entry of `{lock}` is the release's is not known"),
                Some(head),
            ),
        };
        judge(o, &CheckKey::Lockfile, j, now);
    }
    if let Some(path) = &process.changelog {
        let j = changelog_judged(
            path,
            files.and_then(|f| f.changelog.as_ref()),
            &version,
            head,
        );
        judge(o, &CheckKey::Changelog, j, now);
    }
}

fn some_names(list: &[String]) -> String {
    let mut out = list.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if list.len() > 3 {
        let _ = write!(out, " and {} more", list.len() - 3);
    }
    out
}

fn judge_ci(o: &mut Outcome, head: &str, ci: Option<&Read<CiRead>>, agent_working: bool, now: u64) {
    use CheckStatus as S;
    use EvidenceSource::Ci as Src;
    let s = short(head);
    let at = Some(head);
    let j = match ci {
        None => Judged::new(
            S::Unknown,
            Actor::Doppel,
            Src,
            format!("the checks at {s} are not read yet"),
            at,
        ),
        Some(Read::Blind(why)) => Judged::new(
            S::Unknown,
            Actor::Doppel,
            Src,
            format!("could not read the checks at {s}: {}", clip(why, 120)),
            at,
        ),
        Some(Read::Seen(ci)) if ci.head != head => Judged::new(
            S::Unknown,
            Actor::Doppel,
            Src,
            format!("the checks read were for {}, not {s}", short(&ci.head)),
            at,
        ),
        Some(Read::Seen(ci)) if !ci.failed.is_empty() => Judged::new(
            S::Failed,
            if agent_working {
                Actor::Agent
            } else {
                Actor::Developer
            },
            Src,
            format!(
                "{} failed at {s}: {}",
                ci.failed.len(),
                some_names(&ci.failed)
            ),
            at,
        )
        .linked(ci.url.as_deref()),
        Some(Read::Seen(ci)) if !ci.pending.is_empty() => Judged::new(
            S::Waiting,
            Actor::Outside,
            Src,
            format!("{} still running at {s}", ci.pending.len()),
            at,
        )
        .linked(ci.url.as_deref()),
        Some(Read::Seen(ci)) if ci.passed.is_empty() => Judged::new(
            S::Unknown,
            Actor::Outside,
            Src,
            format!("no check passed at {s}; skipped or neutral ones prove nothing"),
            at,
        ),
        Some(Read::Seen(ci)) => Judged::new(
            S::Satisfied,
            Actor::Outside,
            Src,
            format!("{} passed at {s}, none failed", ci.passed.len()),
            at,
        )
        .linked(ci.url.as_deref()),
    };
    judge(o, &CheckKey::Ci, j, now);
}

fn judge_blockers(o: &mut Outcome, now: u64) {
    let revision = o.revision;
    let numbers: Vec<u32> = o
        .checks
        .iter()
        .filter_map(|c| {
            if let CheckKey::Blocker(n) = c.key {
                Some(n)
            } else {
                None
            }
        })
        .collect();
    for n in numbers {
        let settled = o.resolved.get(&n) == Some(&revision);
        let (status, text) = if settled {
            (CheckStatus::Satisfied, "you said it is settled")
        } else {
            (CheckStatus::Waiting, "waiting for you to say it is settled")
        };
        let j = Judged::new(
            status,
            Actor::Developer,
            EvidenceSource::Developer,
            text.to_string(),
            None,
        );
        judge(o, &CheckKey::Blocker(n), j, now);
    }
}

/// Keep the current preparation with its own target and clear the slot.
fn retire_prepared(o: &mut Outcome) {
    if let Some(mut p) = o.prepared.take() {
        if matches!(
            p.state,
            PreparedState::Starting | PreparedState::Running | PreparedState::Ready
        ) {
            p.state = PreparedState::Obsolete;
        }
        o.retired.push(p);
        if o.retired.len() > MAX_RETIRED {
            let extra = o.retired.len() - MAX_RETIRED;
            o.retired.drain(..extra);
        }
    }
}

fn fail_prepared(p: &mut PreparedCorrection, why: &str, now: u64) {
    p.state = PreparedState::Failed;
    p.problems = vec![clip(why, 160)];
    p.ended_at_ms = Some(now);
}

/// Follow the preparation in flight: obsolete when the terms or the head
/// moved, failed without a commit, and once its session is done, checked
/// by code ([`validate`]). A worker's word never makes it ready.
fn follow_prepared(o: &mut Outcome, obs: &Observation, tells: &mut Vec<OutcomeTell>, now: u64) {
    let head = o
        .candidate
        .as_ref()
        .filter(|c| c.state == PrState::Open)
        .map(|c| c.head_sha.clone());
    let obsolete = o.prepared.as_ref().is_some_and(|p| {
        p.version != o.terms.version || head.as_deref().is_some_and(|h| h != p.against_head)
    });
    if obsolete {
        retire_prepared(o);
        return;
    }
    let version = o.terms.version.clone();
    let process = o.terms.process.clone();
    let tried = o.prepared.as_ref().map_or(0, |p| attempts(o, &p.key));
    let id = o.id.clone();
    let Some(p) = o.prepared.as_mut() else {
        return;
    };
    // Only the launch receipt can resolve Starting. A timeout there could
    // authorize a duplicate worker while the first is still unaccounted for.
    if p.state != PreparedState::Running {
        return;
    }
    let waited_out = now.saturating_sub(p.started_at_ms) >= PREPARE_WAIT_MS;
    match &obs.prepared {
        None => {
            if waited_out {
                fail_prepared(p, "it did not produce a commit in time", now);
            }
        }
        Some(Read::Blind(why)) => fail_prepared(p, why, now),
        Some(Read::Seen(read)) if read.head == p.against_head => {
            if read.session_done || waited_out {
                fail_prepared(p, "its session ended without a commit", now);
            }
        }
        Some(Read::Seen(read)) if read.session_done || waited_out => {
            let problems = validate(&version, process.as_ref(), p, read);
            p.commit = Some(read.head.clone());
            p.ended_at_ms = Some(now);
            if problems.is_empty() {
                p.state = PreparedState::Ready;
                p.problems.clear();
            } else {
                let next = if tried < MAX_PREPARE_ATTEMPTS {
                    "I try once more."
                } else {
                    "I leave it to you."
                };
                let text = format!(
                    "The correction on `{}` (commit {}) is not right: {}. {next}",
                    p.branch,
                    short(&read.head),
                    and_list(&problems)
                );
                p.state = PreparedState::Invalid;
                p.problems = problems;
                tells.push(OutcomeTell {
                    outcome_id: id,
                    text,
                    urgent: false,
                    decision: None,
                });
            }
        }
        Some(Read::Seen(_)) => p.state = PreparedState::Running,
    }
}

/// Check a prepared correction against its target by what `git` read in
/// its worktree, never by what its session said: started from the
/// candidate's head on doppel's own branch, committed and clean, changed
/// only the process's files, and they name `version`. Empty: it is right.
#[must_use]
pub fn validate(
    version: &str,
    process: Option<&ReleaseProcess>,
    p: &PreparedCorrection,
    read: &PreparedRead,
) -> Vec<String> {
    let mut problems = Vec::new();
    if read.head == p.against_head {
        problems.push("nothing was committed".to_string());
        return problems;
    }
    if !p.branch.starts_with("doppel/") {
        problems.push("it is not on a branch of doppel's own".to_string());
    }
    if !read.starts_from_candidate {
        problems.push(format!("it does not start from {}", short(&p.against_head)));
    }
    if read.dirty {
        problems.push("it left changes uncommitted".to_string());
    }
    if p.version != version {
        problems.push(format!("it was prepared for {}, not {version}", p.version));
    }
    let Some(process) = process else {
        problems.push(NO_PROCESS.to_string());
        return problems;
    };
    let allowed = process.files();
    let outside: Vec<String> = read
        .changed
        .iter()
        .filter(|f| !allowed.contains(&f.as_str()))
        .map(|f| format!("`{f}`"))
        .collect();
    if read.changed.is_empty() {
        problems.push("it changed no file".to_string());
    } else if !outside.is_empty() {
        problems.push(format!("it also changed {}", some_names(&outside)));
    }
    match &read.manifest {
        Some(v) if v == version => {}
        Some(v) => problems.push(format!("`{}` says {v}", process.manifest)),
        None => problems.push(format!("`{}` names no version", process.manifest)),
    }
    if let (Some(lock), Some(package)) = (&process.lockfile, &process.lock_package) {
        match &read.lock {
            Some(v) if v == version => {}
            Some(v) => problems.push(format!("`{lock}` says {v} for `{package}`")),
            None => problems.push(format!("`{lock}` has no entry for `{package}`")),
        }
    }
    if let Some(path) = &process.changelog
        && read.changelog.top() != Some(version)
    {
        problems.push(format!("`{path}` does not start with {version}"));
    }
    problems
}

// ---- decisions, the next step, the date ------------------------------------

fn decision(kind: DecisionKind, key: String, text: String, choices: Vec<String>) -> Decision {
    Decision {
        key,
        kind,
        text,
        choices,
        asked_at_ms: 0,
    }
}

/// How the candidate differs, in a sentence's middle: "proposes 0.2.2 at
/// abc1234, not 0.3.0: the version in `Cargo.toml` and …".
fn mismatch(o: &Outcome, t: &PrepareTarget) -> String {
    let labels: Vec<String> = t.wrong.iter().map(|k| label(o, k)).collect();
    match &t.found {
        Some(found) if *found != o.terms.version => format!(
            "#{} proposes {found} at {}, not {}: {} need changing",
            t.candidate,
            short(&t.head),
            o.terms.version,
            and_list(&labels)
        ),
        _ => format!(
            "at {} on #{}, {} do not name {}",
            short(&t.head),
            t.candidate,
            and_list(&labels),
            o.terms.version
        ),
    }
}

/// Why doppel will not prepare `t`, when it will not.
fn cannot_prepare(o: &Outcome, t: &PrepareTarget, authority: Authority) -> Option<String> {
    if authority.prepare == Autonomy::Off {
        return Some("this project's settings let me fix nothing for a release".to_string());
    }
    if !authority.isolated_worker {
        return Some(NO_ISOLATED_WORKER.to_string());
    }
    (attempts(o, &t.key) >= MAX_PREPARE_ATTEMPTS
        && o.prepared.as_ref().is_none_or(|p| !p.state.in_flight()))
    .then(|| format!("my {MAX_PREPARE_ATTEMPTS} tries did not come out right"))
}

/// What the owner must decide now, the most pressing first; one at a time.
fn needed_decision(
    o: &Outcome,
    choice: &Choice,
    authority: Authority,
    agent_working: bool,
) -> Option<Decision> {
    use DecisionKind as K;
    let base = o.terms.process.as_ref().map(|p| p.base.clone());
    match choice {
        Choice::Unknown(_) if o.terms.process.is_none() => {
            return Some(decision(
                K::ReleaseProcess,
                format!("process@r{}", o.revision),
                format!(
                    "I can't tell how {} proposes a release: no workflow in `.github/workflows` \
                     names a release branch and the files it changes, so I can't say what ready \
                     means. When one does, I pick it up; or cancel this.",
                    o.terms.project
                ),
                vec!["cancel".to_string()],
            ));
        }
        Choice::Closed(c) => {
            let key = format!("closed@{}", c.number);
            return Some(decision(
                K::CandidateClosed,
                key.clone(),
                format!(
                    "#{} was closed without merging, and no single other release pull request \
                     is open into `{}`. Shall I wait for the next one?",
                    c.number,
                    base.unwrap_or_default()
                ),
                vec![format!("keep:{key}"), "cancel".to_string()],
            ));
        }
        Choice::Several(numbers) => {
            let key = format!(
                "pick@{}",
                numbers
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join(",")
            );
            return Some(decision(
                K::PickCandidate,
                key,
                format!(
                    "Several release pull requests are open: {}. Which one is {} {}?",
                    hash_list(numbers),
                    o.terms.project,
                    o.terms.version
                ),
                numbers.iter().map(|n| format!("bind:{n}")).collect(),
            ));
        }
        Choice::WrongBase(list) => {
            let key = format!(
                "base@{}",
                list.iter()
                    .map(|(n, b)| format!("{n}:{b}"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            return Some(decision(
                K::WrongBase,
                key,
                format!(
                    "{}. The release process targets `{}`, so I don't count it; once it goes \
                     there, I read it.",
                    list.iter()
                        .map(|(n, b)| format!("#{n} goes into `{b}`"))
                        .collect::<Vec<_>>()
                        .join("; "),
                    base.unwrap_or_default()
                ),
                Vec::new(),
            ));
        }
        _ => {}
    }
    if let Some(p) = o
        .prepared
        .as_ref()
        .filter(|p| p.state == PreparedState::Ready)
    {
        let c = o.candidate.as_ref()?;
        return Some(decision(
            K::ApplyPrepared,
            format!("apply@{}", p.key),
            format!(
                "The correction for #{} is ready: commit {} on `{}`, from {} and checked by \
                 code. Nothing was pushed; bringing it into `{}` is yours.",
                c.number,
                p.commit.as_deref().map(short).unwrap_or_default(),
                p.branch,
                short(&p.against_head),
                c.head_ref
            ),
            Vec::new(),
        ));
    }
    if let Some(t) = needs_prepare(o)
        && !owner_keeps(o, &t)
        && o.prepared.as_ref().is_none_or(|p| !p.state.in_flight())
    {
        if let Some(why) = cannot_prepare(o, &t, authority) {
            return Some(decision(
                K::PrepareUnavailable,
                format!("unavailable@{}", t.key),
                format!(
                    "{}. I won't prepare it: {why}. Changing them is yours.",
                    capitalized(&mismatch(o, &t))
                ),
                Vec::new(),
            ));
        }
        if authority.prepare == Autonomy::Ask && !o.approved.contains(&t.key) {
            return Some(decision(
                K::Prepare,
                format!("ask@{}", t.key),
                format!(
                    "{}. Shall I prepare the correction in a worktree of my own from that \
                     commit? It stays there: nothing is pushed to `{}`.",
                    capitalized(&mismatch(o, &t)),
                    t.head_ref
                ),
                vec![format!("prepare:{}", t.key), format!("decline:{}", t.key)],
            ));
        }
    }
    if let Some(ci) = o.check(&CheckKey::Ci)
        && ci.status == CheckStatus::Failed
        && !agent_working
        && let (Some(c), Some(e)) = (o.candidate.as_ref(), ci.evidence.as_ref())
    {
        return Some(decision(
            K::ChecksFailed,
            format!("ci@{}", short(&c.head_sha)),
            format!(
                "On #{}, {}. Making them pass is yours or an agent's; I read them again at each \
                 new commit.",
                c.number, e.text
            ),
            Vec::new(),
        ));
    }
    let open_blocker = o.checks.iter().find_map(|c| match c.key {
        CheckKey::Blocker(n) if c.status != CheckStatus::Satisfied => Some(n),
        _ => None,
    });
    if let Some(n) = open_blocker {
        return Some(decision(
            K::Blocker,
            format!("blocker:{n}@r{}", o.revision),
            format!("Is {} settled?", label(o, &CheckKey::Blocker(n))),
            vec![format!("resolve:{n}")],
        ));
    }
    let v = o.verified.as_ref()?;
    let url = o
        .candidate
        .as_ref()
        .map(|c| c.url.clone())
        .filter(|u| !u.is_empty())
        .map(|u| format!(" ({u})"))
        .unwrap_or_default();
    Some(decision(
        K::Ship,
        format!("ship@r{}@{}", o.revision, short(&v.head)),
        format!(
            "Ready: {} {} holds every check at {} on #{}{url}. Merging it is yours; I merge no \
             release.",
            o.terms.project,
            o.terms.version,
            short(&v.head),
            v.candidate
        ),
        Vec::new(),
    ))
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Keep the decision pending; tell it the first time its key comes up,
/// never again.
fn decide(o: &mut Outcome, needed: Option<Decision>, tells: &mut Vec<OutcomeTell>, now: u64) {
    let Some(mut d) = needed else {
        o.pending = None;
        return;
    };
    if let Some(p) = o.pending.as_mut()
        && p.key == d.key
    {
        p.text = d.text;
        p.choices = d.choices;
        return;
    }
    match o.asked.get(&d.key) {
        Some(at) => d.asked_at_ms = *at,
        None => {
            d.asked_at_ms = now;
            o.asked.insert(d.key.clone(), now);
            trim_asked(o);
            tells.push(tell(o, d.text.clone(), false, Some(d.key.clone())));
        }
    }
    o.pending = Some(d);
}

fn trim_asked(o: &mut Outcome) {
    while o.asked.len() > MAX_ASKED {
        let oldest = o
            .asked
            .iter()
            .min_by_key(|(_, at)| **at)
            .map(|(k, _)| k.clone());
        let Some(k) = oldest else { break };
        o.asked.remove(&k);
    }
}

/// A preparation doppel may start for the current target: wanted, the
/// owner keeps nothing of it, allowed, not used up.
fn may_prepare(o: &Outcome, authority: Authority) -> Option<PrepareTarget> {
    let t = needs_prepare(o)?;
    if owner_keeps(o, &t)
        || o.prepared.as_ref().is_some_and(|p| p.state.in_flight())
        || cannot_prepare(o, &t, authority).is_some()
        || (authority.prepare == Autonomy::Ask && !o.approved.contains(&t.key))
    {
        return None;
    }
    Some(t)
}

fn blind_wait(reads: u32) -> u64 {
    let doublings = reads.saturating_sub(1).min(8);
    BLIND_FIRST_MS
        .saturating_mul(1 << doublings)
        .min(BLIND_MAX_MS)
}

/// Who acts next, on what, and when doppel looks again.
fn plan_next(
    o: &mut Outcome,
    choice: &Choice,
    authority: Authority,
    agent_working: bool,
    now: u64,
) {
    let ci = o.check(&CheckKey::Ci).map(|c| c.status);
    let pending = o.pending.as_ref().map(|d| (d.kind, d.text.clone()));
    let (actor, step, due_ms, blocker) = if o.verified.is_some() {
        (
            Actor::Developer,
            StepKind::Ship,
            now + VERIFIED_FOLLOW_UP_MS,
            None,
        )
    } else if o.prepared.as_ref().is_some_and(|p| p.state.in_flight()) {
        (
            Actor::Doppel,
            StepKind::WaitPrepared,
            now + CI_FOLLOW_UP_MS,
            None,
        )
    } else if let Some(t) = may_prepare(o, authority) {
        let retry = last_failure(o, &t.key).map_or(now, |at| at + PREPARE_RETRY_MS);
        (Actor::Doppel, StepKind::Prepare, retry.max(now), None)
    } else if matches!(choice, Choice::Unknown(_)) && o.terms.process.is_some() {
        (
            Actor::Doppel,
            StepKind::Read,
            now + blind_wait(o.blind_reads),
            None,
        )
    } else if let Some((kind, text)) = pending.filter(|(k, _)| *k != DecisionKind::Ship) {
        let wait = if kind == DecisionKind::ReleaseProcess {
            VERIFIED_FOLLOW_UP_MS
        } else {
            FOLLOW_UP_MS
        };
        (Actor::Developer, StepKind::Decide, now + wait, Some(text))
    } else if ci == Some(CheckStatus::Failed) && agent_working {
        (Actor::Agent, StepKind::WaitAgent, now + FOLLOW_UP_MS, None)
    } else if ci == Some(CheckStatus::Waiting) {
        (
            Actor::Outside,
            StepKind::WaitCi,
            now + CI_FOLLOW_UP_MS,
            None,
        )
    } else if matches!(choice, Choice::Missing) {
        (Actor::Outside, StepKind::Read, now + FOLLOW_UP_MS, None)
    } else {
        (Actor::Doppel, StepKind::Read, now + FOLLOW_UP_MS, None)
    };
    // A deferral the picker wrote on this same step holds until its time
    // (`apply_gate`): reading again on the next beat does not undo it.
    let (due_ms, blocker) = if step == StepKind::Prepare
        && o.next.step == StepKind::Prepare
        && o.next.due_ms > due_ms
        && o.next.due_ms <= now.saturating_add(PREPARE_RETRY_MS)
    {
        (o.next.due_ms, blocker.or_else(|| o.next.blocker.clone()))
    } else {
        (due_ms, blocker)
    };
    o.next = NextStep {
        actor,
        step,
        due_ms,
        blocker: blocker.map(|b| clip(&b, MAX_EVIDENCE_CHARS)),
    };
    o.state = if o.verified.is_some() {
        OutcomeState::Verified
    } else if actor == Actor::Doppel {
        OutcomeState::Active
    } else {
        OutcomeState::Waiting
    };
}

/// What happens next, in one line, for the job and the reminder.
#[must_use]
pub fn step_line(o: &Outcome) -> String {
    match o.next.step {
        StepKind::Ship => "Ready: merging it is yours.".to_string(),
        StepKind::Decide => "It needs your answer.".to_string(),
        StepKind::Prepare => "I prepare the correction next.".to_string(),
        StepKind::WaitPrepared => "My correction is being prepared.".to_string(),
        StepKind::WaitCi => "The checks are still running.".to_string(),
        StepKind::WaitAgent => "An agent is working on the failing checks.".to_string(),
        StepKind::Nothing => "Nothing: it has ended.".to_string(),
        StepKind::Read if o.next.actor == Actor::Outside => {
            "I wait for the release pull request.".to_string()
        }
        StepKind::Read => "I read it again.".to_string(),
    }
}

/// The date the owner gave: tell once when it is close or at risk, once
/// when it passed. It never moves on doppel's own.
fn watch_deadline(o: &mut Outcome, tells: &mut Vec<OutcomeTell>, now: u64) {
    let Some(due) = o.due.clone() else {
        return;
    };
    if o.verified.is_some() {
        return;
    }
    let when = deadline_label(&due, now);
    if now >= due.due_ms {
        if !o.overdue {
            o.overdue = true;
            o.missed_at_ms = Some(now);
            let text = format!(
                "{when} has passed and {} {} is not ready for release: {} still open. {} The \
                 date stays as you said it.",
                o.terms.project,
                o.terms.version,
                and_list(&o.unmet()),
                step_line(o)
            );
            tells.push(tell(o, text, true, None));
        }
        return;
    }
    if o.reminded {
        return;
    }
    let close = due.due_ms - now <= REMIND_BEFORE_MS;
    let next_try = o.next.due_ms.max(now);
    let late = matches!(
        o.next.step,
        StepKind::Prepare | StepKind::Decide | StepKind::WaitPrepared
    ) && next_try.saturating_add(PREPARE_ESTIMATE_MS) >= due.due_ms;
    if close || late {
        o.reminded = true;
        let text = format!(
            "Due {when}, and {} {} is not ready for release yet: {} still open. {}",
            o.terms.project,
            o.terms.version,
            and_list(&o.unmet()),
            step_line(o)
        );
        tells.push(tell(o, text, true, None));
    }
}

// ---- preparing a correction --------------------------------------------------

/// What code knows when the picker reaches an outcome's step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrepareContext {
    /// doppel is on for the project.
    pub enabled: bool,
    /// doppel is paused.
    pub paused: bool,
    pub authority: Authority,
    /// `DoppelService::budget_spent` and `pace`.
    pub budget: Budget,
    /// `DoppelService::backing_off` for the worker's harness.
    pub backing_off: bool,
    /// An agent session of the project is working.
    pub agent_working: bool,
    /// Another preparation or fix of the project is in flight.
    pub busy: bool,
    /// [`prepares_since`] over the project's outcomes.
    pub prepares_today: u32,
    pub now_ms: u64,
}

/// Whether doppel prepares the correction now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrepareGate {
    Go(PrepareTarget),
    /// Fixes wait for the owner's click on exactly this target.
    Ask(PrepareTarget),
    /// Not now: the step is due again at `until_ms`.
    Defer {
        until_ms: u64,
        why: &'static str,
    },
    /// Not at all for this target.
    No(&'static str),
}

/// Every limit a preparation passes, in order, by code alone. Accepting the
/// outcome grants nothing here: the project's stages, the budget, the pace,
/// the harness's back-off and an agent at work all hold.
#[must_use]
pub fn prepare_gate(o: &Outcome, ctx: &PrepareContext) -> PrepareGate {
    use PrepareGate::{Ask, Defer, Go, No};
    if !ctx.enabled {
        return No("doppel is off for this project");
    }
    if ctx.paused {
        return No("doppel is paused");
    }
    if !o.state.is_live() || o.state == OutcomeState::Paused {
        return No("the outcome is not live");
    }
    let Some(t) = needs_prepare(o) else {
        return No("there is nothing to prepare");
    };
    if owner_keeps(o, &t) {
        return No("you keep these files");
    }
    if o.prepared.as_ref().is_some_and(|p| p.state.in_flight()) {
        return No("a correction is being prepared");
    }
    if ctx.authority.prepare == Autonomy::Off {
        return No("this project's settings let me fix nothing for a release");
    }
    if !ctx.authority.isolated_worker {
        return No(NO_ISOLATED_WORKER);
    }
    if attempts(o, &t.key) >= MAX_PREPARE_ATTEMPTS {
        return No("the tries for this commit are used up");
    }
    if ctx.authority.prepare == Autonomy::Ask && !o.approved.contains(&t.key) {
        return Ask(t);
    }
    if let Some(at) = last_failure(o, &t.key)
        && ctx.now_ms < at + PREPARE_RETRY_MS
    {
        return Defer {
            until_ms: at + PREPARE_RETRY_MS,
            why: "the last try failed a short while ago",
        };
    }
    let later = |wait: u64| ctx.now_ms + wait;
    if ctx.budget.spent || !ctx.budget.pace.routine() || ctx.backing_off {
        return Defer {
            until_ms: later(BUDGET_DEFER_MS),
            why: "the budget or the pace holds it back",
        };
    }
    if ctx.agent_working {
        return Defer {
            until_ms: later(AGENT_DEFER_MS),
            why: "an agent is working in the project",
        };
    }
    if ctx.busy {
        return Defer {
            until_ms: later(BUSY_DEFER_MS),
            why: "other work of mine runs in the project",
        };
    }
    if ctx.prepares_today >= PREPARES_PER_DAY {
        return Defer {
            until_ms: later(BUDGET_DEFER_MS),
            why: "enough corrections were prepared today",
        };
    }
    Go(t)
}

/// Record what the gate said short of going: an ask is asked once, a
/// deferral moves the step, a refusal leaves reading. Returns what to tell.
pub fn apply_gate(o: &mut Outcome, gate: &PrepareGate, now: u64) -> Option<OutcomeTell> {
    let mut tells = Vec::new();
    match gate {
        PrepareGate::Go(_) => return None,
        PrepareGate::Ask(t) => {
            let d = decision(
                DecisionKind::Prepare,
                format!("ask@{}", t.key),
                format!(
                    "{}. Shall I prepare the correction in a worktree of my own from that \
                     commit? It stays there: nothing is pushed to `{}`.",
                    capitalized(&mismatch(o, t)),
                    t.head_ref
                ),
                vec![format!("prepare:{}", t.key), format!("decline:{}", t.key)],
            );
            decide(o, Some(d), &mut tells, now);
            o.next = NextStep {
                actor: Actor::Developer,
                step: StepKind::Decide,
                due_ms: now + FOLLOW_UP_MS,
                blocker: o.pending.as_ref().map(|d| d.text.clone()),
            };
            o.state = OutcomeState::Waiting;
        }
        PrepareGate::Defer { until_ms, why } => {
            o.next.due_ms = (*until_ms).max(now);
            o.next.blocker = Some((*why).to_string());
        }
        PrepareGate::No(why) => {
            o.next = NextStep {
                actor: Actor::Doppel,
                step: StepKind::Read,
                due_ms: now + FOLLOW_UP_MS,
                blocker: Some((*why).to_string()),
            };
        }
    }
    o.updated_at_ms = now;
    tells.pop()
}

/// doppel's own branch for a correction: never the release branch.
#[must_use]
pub fn correction_branch(o: &Outcome, t: &PrepareTarget) -> String {
    let version: String = o
        .terms
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .collect();
    format!("doppel/release-{version}-{}-{}", short(&t.head), o.id)
}

/// Reserve the preparation before anything outside runs, so a restart or
/// a second beat never starts it twice. `false`: the target is no longer
/// wanted, or one is in flight.
pub fn begin_prepare(o: &mut Outcome, t: &PrepareTarget, branch: String, now: u64) -> bool {
    let wanted = needs_prepare(o).is_some_and(|now_t| now_t.key == t.key && now_t.head == t.head);
    if !wanted
        || o.prepared.as_ref().is_some_and(|p| p.state.in_flight())
        || !branch.starts_with("doppel/")
        || !safe_ref(&branch)
    {
        return false;
    }
    retire_prepared(o);
    o.prepared = Some(PreparedCorrection {
        key: t.key.clone(),
        terms_revision: o.revision,
        version: o.terms.version.clone(),
        candidate: t.candidate,
        against_head: t.head.clone(),
        branch,
        state: PreparedState::Starting,
        started_at_ms: now,
        ..PreparedCorrection::default()
    });
    if o.pending
        .as_ref()
        .is_some_and(|d| d.kind == DecisionKind::Prepare)
    {
        o.pending = None;
    }
    o.next = NextStep {
        actor: Actor::Doppel,
        step: StepKind::WaitPrepared,
        due_ms: now + CI_FOLLOW_UP_MS,
        blocker: None,
    };
    o.state = OutcomeState::Active;
    o.updated_at_ms = now;
    true
}

/// Its worktree and session exist.
pub fn prepared_started(
    o: &mut Outcome,
    key: &str,
    worktree: String,
    session: String,
    harness: AgentKind,
    now: u64,
) -> bool {
    let Some(p) = o
        .prepared
        .as_mut()
        .filter(|p| p.key == key && p.state == PreparedState::Starting)
    else {
        return false;
    };
    p.worktree = Some(worktree);
    p.session = Some(session);
    p.harness = Some(harness);
    p.state = PreparedState::Running;
    o.updated_at_ms = now;
    true
}

/// It could not start, or broke: no commit will come. Read again now.
pub fn prepare_failed(o: &mut Outcome, key: &str, why: &str, now: u64) -> bool {
    let Some(p) = o
        .prepared
        .as_mut()
        .filter(|p| p.key == key && p.state.in_flight())
    else {
        return false;
    };
    fail_prepared(p, why, now);
    o.next = NextStep {
        actor: Actor::Doppel,
        step: StepKind::Read,
        due_ms: now,
        blocker: None,
    };
    o.updated_at_ms = now;
    true
}

/// The `(doppel:<6 hex>)` line a correction's prompt starts with: the
/// prompt is doppel's, never the owner's typing.
#[must_use]
pub fn claim_tag(o: &Outcome, key: &str) -> String {
    let digest = Sha256::digest(format!("{}\0{key}", o.id).as_bytes());
    let hex = digest.iter().take(3).fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("(doppel:{hex})")
}

/// The prompt of a correction, made by code from the record alone: no
/// pull request title or body, no model output, nothing outside wrote.
/// `None` when a value is not one code would put into a prompt.
#[must_use]
pub fn correction_brief(o: &Outcome, t: &PrepareTarget) -> Option<String> {
    let process = o.terms.process.as_ref()?;
    let files = process.files();
    let safe = files.iter().all(|f| safe_ref(f))
        && safe_ref(&t.head_ref)
        && is_sha(&t.head)
        && version_token(&o.terms.version).as_deref() == Some(o.terms.version.as_str());
    if !safe {
        return None;
    }
    let version = &o.terms.version;
    use super::prompts::{block, fill};
    let lock = if let (Some(lock), Some(package)) = (&process.lockfile, &process.lock_package)
        && safe_ref(package)
    {
        fill(
            block!(RELEASE, "lock"),
            &[("lock", lock), ("package", package), ("version", version)],
        ) + "\n"
    } else {
        String::new()
    };
    let changelog = process.changelog.as_ref().map_or_else(String::new, |path| {
        fill(
            block!(RELEASE, "changelog"),
            &[("changelog", path), ("version", version)],
        ) + "\n"
    });
    Some(fill(
        block!(RELEASE, "brief"),
        &[
            ("claim", &claim_tag(o, &t.key)),
            ("version", version),
            ("head", short(&t.head)),
            ("branch", &t.head_ref),
            ("pr", &t.candidate.to_string()),
            ("manifest", &process.manifest),
            ("lock", &lock),
            ("changelog", &changelog),
            (
                "files",
                &and_list(&files.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>()),
            ),
        ],
    ))
}

// ---- the owner's controls --------------------------------------------------

/// What the owner does to an outcome from its job. Each acts on the
/// record alone; what was read is read again afterwards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Control {
    /// New terms: a new revision. What no longer fits them is dropped.
    Amend {
        #[serde(default)]
        version: Option<String>,
        /// `YYYY-MM-DD`; empty: no date.
        #[serde(default, rename = "dueDate")]
        due_date: Option<String>,
        #[serde(default)]
        blockers: Option<Vec<String>>,
    },
    Pause,
    Resume,
    /// The owner does this check themselves: doppel reads it and leaves it.
    TakeOver {
        check: String,
    },
    HandBack {
        check: String,
    },
    /// Yes to one preparation (`prepare:<key>`).
    AllowPrepare {
        key: String,
    },
    DeclinePrepare {
        key: String,
    },
    /// This pull request is the candidate (`bind:<n>`).
    Bind {
        number: u64,
    },
    /// An agreed blocker is settled (`resolve:<n>`).
    ResolveBlocker {
        n: u32,
    },
    /// Keep waiting (`keep:<decision key>`).
    Keep {
        key: String,
    },
    Cancel,
    /// Closed by the owner: done for them, verified or not.
    Close,
}

impl Control {
    /// A job's action string (`pause`, `prepare:<key>`, `bind:12`, …);
    /// amending carries terms, so it is no action string.
    #[must_use]
    pub fn from_action(action: &str) -> Option<Self> {
        let (verb, arg) = action.split_once(':').unwrap_or((action, ""));
        let arg = arg.to_string();
        Some(match (verb, arg.is_empty()) {
            ("pause", true) => Self::Pause,
            ("resume", true) => Self::Resume,
            ("cancel", true) => Self::Cancel,
            ("close", true) => Self::Close,
            ("take_over", false) => Self::TakeOver { check: arg },
            ("hand_back", false) => Self::HandBack { check: arg },
            ("prepare", false) => Self::AllowPrepare { key: arg },
            ("decline", false) => Self::DeclinePrepare { key: arg },
            ("keep", false) => Self::Keep { key: arg },
            ("bind", false) => Self::Bind {
                number: arg.parse().ok()?,
            },
            ("resolve", false) => Self::ResolveBlocker {
                n: arg.parse().ok()?,
            },
            _ => return None,
        })
    }
}

/// What a control did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Controlled {
    pub outcome: Outcome,
    /// What to say in the thread, made by code.
    pub receipt: Option<String>,
    /// Read the evidence again now.
    pub reconcile: bool,
}

/// Apply the owner's control. Ended outcomes take none.
pub fn control(
    before: &Outcome,
    c: &Control,
    now: u64,
    utc_offset_minutes: i32,
) -> Result<Controlled, &'static str> {
    if !before.state.is_live() {
        return Err("it has ended");
    }
    let mut o = before.clone();
    let mut receipt = None;
    let mut reconcile = true;
    match c {
        Control::Amend {
            version,
            due_date,
            blockers,
        } => {
            let terms = (version.as_deref(), due_date.as_deref(), blockers.as_deref());
            amend(&mut o, terms, now, utc_offset_minutes)?;
            receipt = Some(format!("Changed. {}", self::receipt(&o, now)));
        }
        Control::Pause => {
            if o.state == OutcomeState::Paused {
                return Err("it is paused already");
            }
            o.paused_from = Some(o.state);
            o.state = OutcomeState::Paused;
            o.pending = None;
            reconcile = false;
            receipt = Some(format!(
                "Paused {}. I read nothing and start nothing for it until you resume it.",
                o.title()
            ));
        }
        Control::Resume => {
            if o.state != OutcomeState::Paused {
                return Err("it is not paused");
            }
            o.state = o.paused_from.take().unwrap_or(OutcomeState::Active);
            read_now(&mut o, now);
        }
        Control::TakeOver { check } => {
            let key = known_check(&o, check)?;
            if !o.held.insert(key.clone()) {
                return Err("it is yours already");
            }
            if let Some(ch) = o.checks.iter_mut().find(|ch| ch.key == key) {
                ch.next_actor = Actor::Developer;
            }
            if key.in_files() {
                if o.prepared.as_ref().is_some_and(|p| p.state.in_flight()) {
                    retire_prepared(&mut o);
                }
                drop_pending(
                    &mut o,
                    &[
                        DecisionKind::Prepare,
                        DecisionKind::PrepareUnavailable,
                        DecisionKind::ApplyPrepared,
                    ],
                );
            }
            receipt = Some(format!(
                "{} is yours: I read it and leave it to you until you hand it back.",
                capitalized(&label(&o, &key))
            ));
        }
        Control::HandBack { check } => {
            let key = known_check(&o, check)?;
            if !o.held.remove(&key) {
                return Err("it is not yours");
            }
            read_now(&mut o, now);
        }
        Control::AllowPrepare { key } => {
            let current = needs_prepare(&o).map(|t| t.key);
            if current.as_deref() != Some(key.as_str()) {
                return Err("that correction is no longer the current one");
            }
            o.declined.retain(|k| k != key);
            if !o.approved.contains(key) {
                o.approved.push(key.clone());
                trim_list(&mut o.approved);
            }
            drop_pending(&mut o, &[DecisionKind::Prepare]);
            read_now(&mut o, now);
        }
        Control::DeclinePrepare { key } => {
            o.approved.retain(|k| k != key);
            if !o.declined.contains(key) {
                o.declined.push(key.clone());
                trim_list(&mut o.declined);
            }
            drop_pending(&mut o, &[DecisionKind::Prepare]);
            receipt = Some("Fine, I leave those files to you.".to_string());
        }
        Control::Bind { number } => {
            if *number == 0 {
                return Err("no such pull request");
            }
            o.candidate = None;
            o.chosen = Some(*number);
            o.verified = None;
            drop_pending(
                &mut o,
                &[DecisionKind::PickCandidate, DecisionKind::CandidateClosed],
            );
            read_now(&mut o, now);
        }
        Control::ResolveBlocker { n } => {
            if o.check(&CheckKey::Blocker(*n)).is_none() {
                return Err("no such blocker");
            }
            o.resolved.insert(*n, o.revision);
            drop_pending(&mut o, &[DecisionKind::Blocker]);
            read_now(&mut o, now);
        }
        Control::Keep { key } => {
            let kind = match &o.pending {
                Some(d) if d.key == *key => d.kind,
                _ => return Err("that question is no longer open"),
            };
            o.pending = None;
            if kind == DecisionKind::CandidateClosed {
                o.candidate = None;
            }
            read_now(&mut o, now);
        }
        Control::Cancel => {
            end(&mut o, OutcomeState::Cancelled, false, now);
            reconcile = false;
            receipt = Some(format!(
                "Cancelled {}. I will start no more work. A session already running in its worktree may finish.",
                o.title()
            ));
        }
        Control::Close => {
            let at_head = o.candidate.as_ref().map(|c| c.head_sha.clone());
            let verified = o.verified.as_ref().is_some_and(|v| {
                Some(&v.head) == at_head.as_ref() && v.terms_revision == o.revision
            });
            end(&mut o, OutcomeState::Closed, verified, now);
            reconcile = false;
            receipt = Some(if verified {
                format!("Closed {}: it was ready.", o.title())
            } else {
                format!(
                    "Closed {} as not verified: {} did not hold at the last read.",
                    o.title(),
                    and_list(&o.unmet())
                )
            });
        }
    }
    o.updated_at_ms = now;
    Ok(Controlled {
        outcome: o,
        receipt,
        reconcile,
    })
}

fn known_check(o: &Outcome, check: &str) -> Result<CheckKey, &'static str> {
    CheckKey::parse(check)
        .filter(|k| o.check(k).is_some())
        .ok_or("no such check")
}

fn drop_pending(o: &mut Outcome, kinds: &[DecisionKind]) {
    if o.pending.as_ref().is_some_and(|d| kinds.contains(&d.kind)) {
        o.pending = None;
    }
}

fn trim_list(list: &mut Vec<String>) {
    const KEEP: usize = 16;
    if list.len() > KEEP {
        let extra = list.len() - KEEP;
        list.drain(..extra);
    }
}

fn read_now(o: &mut Outcome, now: u64) {
    o.next = NextStep {
        actor: Actor::Doppel,
        step: StepKind::Read,
        due_ms: now,
        blocker: None,
    };
}

fn end(o: &mut Outcome, state: OutcomeState, verified: bool, now: u64) {
    retire_prepared(o);
    o.closure = Some(Closure {
        by: Actor::Developer,
        verified,
        candidate: o.candidate.as_ref().map(|c| c.number),
        head: o.candidate.as_ref().map(|c| c.head_sha.clone()),
    });
    o.state = state;
    o.paused_from = None;
    o.pending = None;
    o.closed_at_ms = Some(now);
    o.next = NextStep {
        actor: Actor::Developer,
        step: StepKind::Nothing,
        due_ms: now,
        blocker: None,
    };
}

/// New terms. The version, the date and the blockers are the owner's
/// words; each change is a new revision, and what was judged against the
/// old terms counts no more. Work that does not depend on what changed
/// stays: a new date keeps the correction and the settled blockers.
fn amend(
    o: &mut Outcome,
    (version, due_date, blockers): (Option<&str>, Option<&str>, Option<&[String]>),
    now: u64,
    utc_offset_minutes: i32,
) -> Result<(), &'static str> {
    let version = match version.map(str::trim) {
        None => None,
        Some(v) => Some(version_token(v).ok_or("say the version as 0.3.0")?),
    };
    let due = match due_date.map(str::trim) {
        None => None,
        Some("") => Some(None),
        Some(date) => {
            let due_ms = parse_due(date, utc_offset_minutes, now).ok_or("that is no date ahead")?;
            Some(Some(Deadline {
                date: date.to_string(),
                said: date.to_string(),
                due_ms,
                utc_offset_minutes,
            }))
        }
    };
    let blockers = match blockers {
        None => None,
        Some(list) => {
            let list: Vec<String> = list
                .iter()
                .map(|b| clip(&redact_text(b.trim()), MAX_BLOCKER_CHARS))
                .filter(|b| !b.is_empty())
                .collect();
            if list.len() > MAX_BLOCKERS {
                return Err("at most five blockers");
            }
            Some(list)
        }
    };
    let new_version = version.filter(|v| *v != o.terms.version);
    let new_due = due.filter(|d| d.as_ref().map(|d| &d.date) != o.due.as_ref().map(|d| &d.date));
    let new_blockers = blockers.filter(|b| *b != o.terms.blockers);
    if new_version.is_none() && new_due.is_none() && new_blockers.is_none() {
        return Err("that changes nothing");
    }
    let old_blockers = o.terms.blockers.clone();
    let old_revision = o.revision;
    o.revision = o.revision.saturating_add(1);
    if let Some(v) = new_version {
        o.terms.version = v;
        o.seen_version = None;
        if o.prepared
            .as_ref()
            .is_some_and(|p| p.version != o.terms.version)
        {
            retire_prepared(o);
        }
        for ch in &mut o.checks {
            if ch.key.in_files() || ch.key == CheckKey::Candidate {
                *ch = OutcomeCheck::new(ch.key.clone(), now);
            }
        }
    }
    if let Some(d) = new_due {
        let ahead = d.as_ref().is_none_or(|d| d.due_ms > now);
        o.due = d;
        o.reminded = false;
        if ahead {
            o.overdue = false;
            o.missed_at_ms = None;
        }
    }
    if let Some(b) = new_blockers {
        o.terms.blockers = b;
    }
    // A settled blocker stays settled while its words stay.
    let carried: BTreeMap<u32, u32> = o
        .resolved
        .iter()
        .filter(|&(n, rev)| {
            *rev == old_revision && {
                let i = (*n as usize).checked_sub(1);
                let old = i.and_then(|i| old_blockers.get(i));
                old.is_some() && old == i.and_then(|i| o.terms.blockers.get(i))
            }
        })
        .map(|(n, _)| (*n, o.revision))
        .collect();
    o.resolved = carried;
    sync_checks(o, now);
    o.verified = None;
    o.pending = None;
    if o.state != OutcomeState::Paused {
        o.state = OutcomeState::Active;
    } else if o.paused_from == Some(OutcomeState::Verified) {
        o.paused_from = Some(OutcomeState::Active);
    }
    read_now(o, now);
    Ok(())
}

/// The process became known after acceptance (a workflow was added, or a
/// manifest named its package): taken over without a new revision, since
/// the owner's terms did not change.
pub fn adopt_process(o: &mut Outcome, process: ReleaseProcess, now: u64) -> bool {
    if !o.state.is_live() || o.terms.process.as_ref() == Some(&process) {
        return false;
    }
    let had = o.terms.process.is_some();
    o.terms.process = Some(process);
    sync_checks(o, now);
    if had {
        o.verified = None;
    }
    drop_pending(o, &[DecisionKind::ReleaseProcess]);
    if o.state != OutcomeState::Paused {
        read_now(o, now);
    }
    o.updated_at_ms = now;
    true
}

// ---- the picker's step -------------------------------------------------------

/// Outcome steps reach the picker as duty steps whose id starts with this:
/// `outcome:<outcome id>:prepare`. No duty id does (`d` + 10 hex).
pub const STEP_PREFIX: &str = "outcome:";

/// The picker's id for an outcome's step.
#[must_use]
pub fn step_id(outcome_id: &str) -> String {
    format!("{STEP_PREFIX}{outcome_id}:prepare")
}

/// The outcome id of a step id from [`step_id`]; `None` for any other id.
#[must_use]
pub fn parse_step_id(id: &str) -> Option<&str> {
    let outcome_id = id.strip_prefix(STEP_PREFIX)?.strip_suffix(":prepare")?;
    let ok = outcome_id.len() == 11
        && outcome_id.starts_with('o')
        && outcome_id[1..].bytes().all(|b| b.is_ascii_hexdigit());
    ok.then_some(outcome_id)
}

/// The preparations due now, as the selector's input
/// (`select::rank_work` ranks them with the duties: a date within a day
/// makes one due work). Only a step the record says is doppel's, is due,
/// and is still wanted; its gate is [`prepare_gate`].
#[must_use]
pub fn step_candidates(
    outcomes: &[Outcome],
    now_ms: u64,
    utc_offset_minutes: i32,
) -> Vec<Candidate> {
    outcomes
        .iter()
        .filter(|o| {
            o.state.is_live()
                && o.state != OutcomeState::Paused
                && o.kind == OutcomeKind::ReleaseReadiness
                && o.next.actor == Actor::Doppel
                && o.next.step == StepKind::Prepare
                && o.next.due_ms <= now_ms
                && needs_prepare(o).is_some()
        })
        .map(|o| {
            let asked = day_label(o.created_at_ms, now_ms, utc_offset_minutes);
            let found = o
                .seen_version
                .as_deref()
                .filter(|v| version_token(v).as_deref() == Some(*v))
                .map_or_else(
                    || " does not name it".to_string(),
                    |v| format!(" proposes {v}"),
                );
            Candidate {
                duty_id: step_id(&o.id),
                rung: Rung::Commitment,
                kind: WorkKind::Maintain,
                reason: format!(
                    "you asked me on {asked} to get {} {} ready for release, and its release \
                     pull request{found}",
                    o.terms.project, o.terms.version
                ),
                because: format!(
                    "the developer asked on {asked} for {} {} to be made ready for release, and \
                     its release pull request{found}",
                    o.terms.project, o.terms.version
                ),
                due_ms: o.due.as_ref().map(|d| d.due_ms),
                since_ms: o.created_at_ms,
            }
        })
        .collect()
}

// ---- the job -----------------------------------------------------------------

/// One check as the job shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckView {
    pub key: String,
    pub label: String,
    pub status: CheckStatus,
    pub next_actor: Actor,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
    /// The commit it was read at, short.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    /// The owner took it over.
    pub held: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateView {
    pub number: u64,
    pub url: String,
    pub head_ref: String,
    pub base: String,
    pub head: String,
    pub state: PrState,
    pub draft: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedView {
    pub state: PreparedState,
    pub branch: String,
    pub against: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedView {
    pub candidate: u64,
    pub head: String,
    pub at_ms: u64,
    pub confirmed_at_ms: u64,
}

/// The one job an outcome is in the UI: updated in place, never a new
/// message per change. Every line is code-made from the record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeView {
    /// Editable values are independent of labels and the viewer's time zone.
    pub version: String,
    pub blockers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    pub id: String,
    pub project_slug: String,
    pub title: String,
    pub state: OutcomeState,
    pub revision: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_label: Option<String>,
    pub overdue: bool,
    /// What is checked, as in the receipt.
    pub scope: String,
    /// Where doppel stops.
    pub stop: &'static str,
    /// What the owner said.
    pub said: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<CandidateView>,
    pub checks: Vec<CheckView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepared: Option<PreparedView>,
    pub next_actor: Actor,
    pub next_step: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_due_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<Decision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified: Option<VerifiedView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closure: Option<Closure>,
    /// The ⋯ actions it takes now ([`Control::from_action`]; `amend`
    /// opens the terms).
    pub actions: Vec<String>,
    pub updated_at_ms: u64,
}

/// The job of `o`, for the project `slug`.
#[must_use]
pub fn view(o: &Outcome, slug: &str, now_ms: u64) -> OutcomeView {
    let checks = o
        .checks
        .iter()
        .map(|c| CheckView {
            key: c.key.as_key(),
            label: label(o, &c.key),
            status: c.status,
            next_actor: c.next_actor,
            text: c
                .evidence
                .as_ref()
                .map(|e| e.text.clone())
                .unwrap_or_default(),
            url: c.evidence.as_ref().and_then(|e| e.url.clone()),
            observed_at_ms: c.evidence.as_ref().map(|e| e.observed_at_ms),
            at: c
                .evidence
                .as_ref()
                .and_then(|e| e.revision.as_deref())
                .map(|r| short(r).to_string()),
            held: o.held.contains(&c.key),
        })
        .collect();
    let live = o.state.is_live();
    let mut actions = Vec::new();
    if live {
        actions.push("amend".to_string());
        actions.push(if o.state == OutcomeState::Paused {
            "resume".to_string()
        } else {
            "pause".to_string()
        });
        for c in &o.checks {
            let key = c.key.as_key();
            if o.held.contains(&c.key) {
                actions.push(format!("hand_back:{key}"));
            } else if !matches!(c.key, CheckKey::Blocker(_)) {
                actions.push(format!("take_over:{key}"));
            }
        }
        if let Some(d) = &o.pending {
            actions.extend(d.choices.iter().filter(|c| *c != "cancel").cloned());
        }
        actions.push("close".to_string());
        actions.push("cancel".to_string());
    }
    OutcomeView {
        version: o.terms.version.clone(),
        blockers: o.terms.blockers.clone(),
        due_date: o.due.as_ref().map(|d| d.date.clone()),
        id: o.id.clone(),
        project_slug: slug.to_string(),
        title: o.title(),
        state: o.state,
        revision: o.revision,
        due_ms: o.due.as_ref().map(|d| d.due_ms),
        due_label: o.due.as_ref().map(|d| deadline_label(d, now_ms)),
        overdue: o.overdue,
        scope: scope(o).unwrap_or_else(|| NO_PROCESS.to_string()),
        stop: STOP_LINE,
        said: o.source.said.clone(),
        candidate: o.candidate.as_ref().map(|c| CandidateView {
            number: c.number,
            url: c.url.clone(),
            head_ref: c.head_ref.clone(),
            base: c.base_ref.clone(),
            head: short(&c.head_sha).to_string(),
            state: c.state,
            draft: c.draft,
        }),
        checks,
        prepared: o.prepared.as_ref().map(|p| PreparedView {
            state: p.state,
            branch: p.branch.clone(),
            against: short(&p.against_head).to_string(),
            commit: p.commit.as_deref().map(|c| short(c).to_string()),
            worktree: p.worktree.clone(),
            problems: p.problems.clone(),
        }),
        next_actor: o.next.actor,
        next_step: step_line(o),
        next_due_ms: (live && o.state != OutcomeState::Paused).then_some(o.next.due_ms),
        blocker: o.next.blocker.clone(),
        decision: o.pending.clone(),
        verified: o.verified.as_ref().map(|v| VerifiedView {
            candidate: v.candidate,
            head: short(&v.head).to_string(),
            at_ms: v.at_ms,
            confirmed_at_ms: v.confirmed_at_ms,
        }),
        closure: o.closure.clone(),
        actions,
        updated_at_ms: o.updated_at_ms,
    }
}
