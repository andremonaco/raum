//! What doppel owes (C2): one record per duty, followed until evidence
//! settles it.
//!
//! An item is a card, something to show the developer. A [`Duty`] is
//! something owed: who acts next, by when, and the evidence that will settle
//! it. A duty may point at an item (`item_id`); it never copies the item's
//! state. Code opens and closes duties from evidence; the model only judges
//! inside one, and every such judgement is checked by code first.
//!
//! The record is stored in the `duties` table ([`DoppelStore::open_duty`],
//! [`DoppelStore::update_duty`], [`DoppelStore::duties`]); this module holds
//! the types and the pure rules: subjects and ids, the revision of a
//! worktree, check keys, when a duty tells the developer, and the spending
//! gate for paid steps. [`engine`] steps the live duties once a beat;
//! [`condition`] keeps the standing failures (gap 1); [`verify`], [`fix`]
//! and [`decision`] are the per-kind steps. [`work`] holds what the five
//! kinds beyond them share (an issue, a hard dependency update, a tidy
//! pass, exploring toward a focus, errors in a log): their specs, the gate
//! of their paid step and the candidates the picker ranks.
//!
//! [`DoppelStore::open_duty`]: super::store::DoppelStore::open_duty
//! [`DoppelStore::update_duty`]: super::store::DoppelStore::update_duty
//! [`DoppelStore::duties`]: super::store::DoppelStore::duties

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::model::WorkKind;
use super::origin::Origin;
use super::select::Candidate;
use super::situation::Rung;
use super::tempo::Pace;

pub mod condition;
pub mod decision;
pub mod engine;
pub mod evolve;
pub mod fix;
pub mod maintain;
pub mod operate;
pub mod publish;
pub mod respond;
pub mod tidy;
pub mod verify;
pub mod work;

#[cfg(test)]
mod tests;

const MINUTE_MS: u64 = 60 * 1000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;

/// Evidence kept per duty: the first, then the newest.
pub const MAX_EVIDENCE: usize = 12;
/// Live duties per kind and project; opening another is refused.
pub const MAX_LIVE_PER_KIND: usize = 20;
/// Settled duties are kept this long after their last change.
pub const DUTY_KEEP_MS: u64 = 30 * DAY_MS;
/// A duty this close to its date tells the developer, once.
pub const DUE_HORIZON_MS: u64 = 4 * HOUR_MS;
/// Duties stepped per project and beat.
pub const MAX_DUTY_STEPS_PER_BEAT: usize = 8;
/// When a duty that did not change is looked at again.
pub const POLL_MS: u64 = 20 * MINUTE_MS;
/// How long doppel waits for a result it cannot see before it hands the
/// duty to the developer. Never a reason to call it done.
pub const GIVE_UP_MS: u64 = DAY_MS;
/// How long uncommitted work is waited for.
pub const COMMIT_WAIT_MS: u64 = 3 * DAY_MS;
/// How long a deployment of a merged fix is waited for.
pub const DEPLOY_WAIT_MS: u64 = 3 * DAY_MS;
/// Finished turns a failed look skipped are kept this long for a look.
pub const UNJUDGED_KEEP_MS: u64 = 7 * DAY_MS;
/// First retry after a step could not see its result; doubles per attempt.
const BACKOFF_FIRST_MS: u64 = 30 * MINUTE_MS;
/// The longest wait between two retries.
const BACKOFF_MAX_MS: u64 = 6 * HOUR_MS;
/// Paid attempts after which a duty step is no longer started.
const MAX_ATTEMPTS: u32 = 3;
/// Longest check key.
const MAX_CHECK_KEY: usize = 60;

/// What kind of thing is owed. Later packages add kinds as variants plus a
/// step of their own; a row of a kind this build does not know loads as
/// [`DutyKind::Other`] and is never rewritten.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum DutyKind {
    /// A check a session left open, at one worktree and revision.
    Verify,
    /// A failure doppel saw that is still reported.
    Condition,
    /// A fix doppel started, followed past its merge.
    Fix,
    /// What an investigation decided, and who acts on it.
    Decision,
    /// A release followed against the steps the owner approved (plan 25
    /// §3.18): code only, no model step, free.
    Recipe,
    /// A GitHub issue waiting for an answer, followed to a decision.
    Respond,
    /// A dependency update that is not a plain merge, followed to a
    /// decision.
    Maintain,
    /// A pass over what has piled up in the code and in git.
    Tidy,
    /// Exploring toward the project's focus.
    Evolve,
    /// An error a log the developer allowed keeps showing.
    Operate,
    /// A reviewed commit of doppel's that waits for the developer's click
    /// before raum pushes it (plan 70): free, settled only by their answer.
    Publish,
    /// Written by a newer raum. Also the default, which the store refuses
    /// to open: every duty names its kind.
    #[default]
    #[serde(other)]
    Other,
}

impl DutyKind {
    pub const ALL: [Self; 11] = [
        Self::Verify,
        Self::Condition,
        Self::Fix,
        Self::Decision,
        Self::Recipe,
        Self::Respond,
        Self::Maintain,
        Self::Tidy,
        Self::Evolve,
        Self::Operate,
        Self::Publish,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verify => "verify",
            Self::Condition => "condition",
            Self::Fix => "fix",
            Self::Decision => "decision",
            Self::Recipe => "recipe",
            Self::Respond => "respond",
            Self::Maintain => "maintain",
            Self::Tidy => "tidy",
            Self::Evolve => "evolve",
            Self::Operate => "operate",
            Self::Publish => "publish",
            Self::Other => "other",
        }
    }

    /// One live row per subject; a recurrence after done or dropped is a
    /// new row.
    #[must_use]
    pub fn recurs(self) -> bool {
        matches!(
            self,
            Self::Condition | Self::Respond | Self::Maintain | Self::Operate
        )
    }

    /// A failure that keeps "all clear" from being said while it is live.
    #[must_use]
    pub fn standing(self) -> bool {
        matches!(self, Self::Condition | Self::Operate)
    }

    /// May stand in for a standing duty whose subject is in its
    /// `anchor.keys`, in the receipt and the briefing (still counted as not
    /// all clear): a dependency update stands in for the alert it fixes.
    #[must_use]
    pub fn covers_standing(self) -> bool {
        matches!(self, Self::Maintain)
    }

    /// Whether a subject is owed once only: any row with it, settled or
    /// not, is the duty. Otherwise only a live row is (one live per
    /// subject, as a check at a revision or a recurring failure).
    pub(crate) fn once_per_subject(self) -> bool {
        !self.recurs() && self != Self::Verify
    }
}

/// Where a duty stands. `open`, `waiting` and `blocked` are live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DutyState {
    /// Someone is expected to act; `next_actor` says who.
    #[default]
    Open,
    /// The next step is time or someone outside (CI running, a question
    /// asked).
    Waiting,
    /// It cannot move without the developer (a failure, or doppel cannot
    /// see).
    Blocked,
    /// Settled; `result` says by what evidence.
    Done,
    /// No longer owed.
    Dropped,
}

impl DutyState {
    #[must_use]
    pub fn is_live(self) -> bool {
        matches!(self, Self::Open | Self::Waiting | Self::Blocked)
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Dropped => "dropped",
        }
    }
}

/// Who acts next. Also who acted in the learning plan's episodes: one enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Actor {
    #[default]
    Doppel,
    Developer,
    /// A coding agent's session.
    Agent,
    /// Someone or something outside: CI, a reviewer, a deployment.
    Outside,
}

impl Actor {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Doppel => "doppel",
            Self::Developer => "developer",
            Self::Agent => "agent",
            Self::Outside => "outside",
        }
    }
}

/// Where a piece of evidence came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    Session,
    Ci,
    PullRequest,
    Deployment,
    Watch,
    Probe,
    Research,
    Developer,
    Logs,
    Model,
    /// raum's own code; also what an older build reads a newer source as.
    #[default]
    #[serde(other)]
    Code,
}

/// One dated observation about a duty's subject.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Evidence {
    pub source: EvidenceSource,
    /// The commit the evidence is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub at_ms: u64,
    /// One line, redacted: a quote, a conclusion, "could not see: …".
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Verify only: `"<session>#<journal seq>#<check key>"`, so a finished
    /// turn is never applied twice ([`claim_prefix`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claim: Option<String>,
}

/// A worktree's revision: its branch, its head commit, and whether it had
/// work that was not committed (untracked files included).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Revision {
    /// Empty when detached.
    pub branch: String,
    pub head: String,
    pub dirty: bool,
}

impl Revision {
    /// The first seven characters of the head.
    #[must_use]
    pub fn short(&self) -> &str {
        self.head.get(..7).unwrap_or(&self.head)
    }
}

/// What a duty is tied to. Which fields a kind uses is said on each.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Anchor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The path whose revision is read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<Revision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_sha: Option<String>,
    /// Fix: the reports that must be gone. Condition: its key.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<String>,
    /// Verify: the one check, as the session named it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// Verify: [`check_key`] of `check`, part of the subject.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_key: Option<String>,
    /// Fix: where a deployment is owed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<String>,
    /// Fix: when the last owed deployment was seen succeed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deployed_at_ms: Option<u64>,
    /// Fix, step `symptom`: keys seen passing since the step began.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub confirmed: Vec<String>,
    /// Decision: the thread message that carries it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<u64>,
}

/// One thing doppel owes, as stored (the whole record is the row's `body`;
/// the table's other columns index it).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Duty {
    pub id: String,
    pub kind: DutyKind,
    /// The stable key of what it is about ([`verify_subject`], a fact key,
    /// [`fix_subject`], [`decision_subject`]).
    pub subject: String,
    pub state: DutyState,
    pub next_actor: Actor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_ms: Option<u64>,
    /// At most [`MAX_EVIDENCE`]: the first, then the newest.
    pub evidence: Vec<Evidence>,
    /// One plain line for the developer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    pub attempts: u32,
    /// When it is stepped next; also the next poll of a duty that did not
    /// change.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at_ms: Option<u64>,
    /// With `run_cap` 0: this duty may not spend at all.
    pub cost_cap_micros: u64,
    pub spent_micros: u64,
    /// Paid runs allowed; binds where a harness reports no price.
    pub run_cap: u32,
    pub runs: u32,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    /// For display after the item is gone.
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    pub origin: Origin,
    /// Kind-specific.
    pub step: String,
    pub step_since_ms: u64,
    /// When `next_actor` last changed.
    pub actor_since_ms: u64,
    /// The last time a watch or run actually covered this subject.
    pub observed_at_ms: u64,
    pub anchor: Anchor,
    /// Kind-specific state of later kinds; `result` stays one plain line.
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    pub detail: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notified_at_ms: Option<u64>,
}

/// What a message or line about a duty may offer in its ⋯ menu.
pub const ACTION_DONE: &str = "done";
pub const ACTION_DROP: &str = "drop";
/// Why an action a duty does not offer is refused, unless its kind says
/// more.
const NOT_OFFERED: &str = "That is not offered here.";
/// Why a held push is not settled from a menu.
pub const PUBLISH_REFUSAL: &str = "Answer its question: Allow or Not this one.";

impl Duty {
    /// The ⋯ entries a message or line about this duty offers: `done`
    /// (Already done) and `drop` (Not needed) for a live verify, fix or
    /// decision duty; nothing for a condition, which closes on evidence
    /// only, or for a settled duty; the work kinds' own ([`work::actions`]).
    #[must_use]
    pub fn actions(&self) -> Vec<&'static str> {
        if !self.state.is_live() {
            return Vec::new();
        }
        match self.kind {
            DutyKind::Verify | DutyKind::Fix | DutyKind::Decision | DutyKind::Recipe => {
                vec![ACTION_DONE, ACTION_DROP]
            }
            DutyKind::Respond
            | DutyKind::Maintain
            | DutyKind::Tidy
            | DutyKind::Evolve
            | DutyKind::Operate => work::actions(self),
            DutyKind::Condition | DutyKind::Publish | DutyKind::Other => Vec::new(),
        }
    }

    /// Why an action not in [`Self::actions`] is refused.
    #[must_use]
    pub fn settle_refusal(&self) -> &'static str {
        if !self.state.is_live() {
            return "This is already settled.";
        }
        match self.kind {
            DutyKind::Condition => "A failure closes when it is no longer reported.",
            DutyKind::Other => "This version of raum cannot settle it.",
            DutyKind::Publish => PUBLISH_REFUSAL,
            DutyKind::Respond
            | DutyKind::Maintain
            | DutyKind::Tidy
            | DutyKind::Evolve
            | DutyKind::Operate => work::settle_refusal(self).unwrap_or(NOT_OFFERED),
            DutyKind::Verify | DutyKind::Fix | DutyKind::Decision | DutyKind::Recipe => NOT_OFFERED,
        }
    }

    /// The link to show with it: the newest evidence that has one.
    #[must_use]
    pub fn link(&self) -> Option<&str> {
        self.evidence.iter().rev().find_map(|e| e.url.as_deref())
    }

    /// For the frontend. `checked_at_ms`: when what settles it was last
    /// looked at (a condition passes its `observed_at_ms`).
    #[must_use]
    pub fn view(&self, checked_at_ms: u64, covered_by: Option<String>) -> DutyView {
        let actions = self.actions();
        let cleanups = if actions.contains(&tidy::ACTION_CLEANUP) {
            tidy::TidyDetail::of(self)
                .proposals
                .into_iter()
                .map(|p| p.title)
                .collect()
        } else {
            Vec::new()
        };
        let operate = (self.kind == DutyKind::Operate).then(|| operate::OperateDetail::of(self));
        DutyView {
            id: self.id.clone(),
            kind: self.kind,
            state: self.state,
            next_actor: self.next_actor,
            title: self.title.clone(),
            result: self.result.clone(),
            due_ms: self.due_ms,
            retry_at_ms: self.retry_at_ms,
            item_id: self.item_id.clone(),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            closed_at_ms: self.closed_at_ms,
            link: self.link().map(str::to_owned),
            checked_at_ms,
            actions,
            standing: self.kind.standing(),
            covered_by,
            target: operate.as_ref().map(|o| o.target.clone()),
            sig: operate.and_then(|o| o.sig),
            cleanups,
        }
    }

    /// The selector's input for this duty's paid step (C4): copies `id`,
    /// `due_ms` and `created_at_ms`; the caller chooses the rest. Decides
    /// nothing: the work plan's `work::candidates` is the only list builder.
    #[must_use]
    pub fn candidate(
        &self,
        rung: Rung,
        kind: WorkKind,
        reason: String,
        because: String,
    ) -> Candidate {
        Candidate {
            duty_id: self.id.clone(),
            rung,
            kind,
            reason,
            because,
            due_ms: self.due_ms,
            since_ms: self.created_at_ms,
        }
    }

    /// Keep the first piece of evidence and the newest, at most
    /// [`MAX_EVIDENCE`] in all.
    pub fn trim_evidence(&mut self) {
        let n = self.evidence.len();
        if n > MAX_EVIDENCE {
            self.evidence.drain(1..=n - MAX_EVIDENCE);
        }
    }
}

/// What opening a duty needs; the store fills in the rest.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewDuty {
    pub kind: DutyKind,
    pub subject: String,
    pub title: String,
    pub state: DutyState,
    pub next_actor: Actor,
    pub step: String,
    pub anchor: Anchor,
    pub evidence: Vec<Evidence>,
    pub result: Option<String>,
    pub item_id: Option<String>,
    pub origin: Origin,
    pub due_ms: Option<u64>,
    pub cost_cap_micros: u64,
    pub run_cap: u32,
    pub detail: serde_json::Value,
    /// When it started, if before now (a condition: when its fact was
    /// first seen).
    pub created_at_ms: Option<u64>,
    /// When what it is about was last seen as it is (a condition: failing).
    pub observed_at_ms: u64,
}

impl NewDuty {
    /// The record as first written, before the store gives it an id.
    pub(crate) fn into_duty(self, id: String, now_ms: u64) -> Duty {
        let closed = !self.state.is_live();
        let mut duty = Duty {
            id,
            kind: self.kind,
            subject: self.subject,
            state: self.state,
            next_actor: self.next_actor,
            due_ms: self.due_ms,
            evidence: self.evidence,
            result: self.result,
            cost_cap_micros: self.cost_cap_micros,
            run_cap: self.run_cap,
            created_at_ms: self.created_at_ms.unwrap_or(now_ms),
            updated_at_ms: now_ms,
            title: self.title,
            item_id: self.item_id,
            origin: self.origin,
            step: self.step,
            step_since_ms: now_ms,
            actor_since_ms: now_ms,
            anchor: self.anchor,
            detail: self.detail,
            closed_at_ms: closed.then_some(now_ms),
            observed_at_ms: self.observed_at_ms,
            ..Duty::default()
        };
        duty.trim_evidence();
        duty
    }
}

/// What [`DoppelStore::open_duty`](super::store::DoppelStore::open_duty)
/// did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    New(Duty),
    /// The subject is already owed: this is the duty.
    Existing(Duty),
    /// Not opened, and why (for the log).
    Refused(&'static str),
}

/// What one step of a duty found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Nothing changed: look again after [`POLL_MS`].
    Stay,
    /// The result could not be seen, and why: retried with a backoff,
    /// handed to the developer after [`GIVE_UP_MS`].
    Blind(String),
    /// The duty as it is now.
    To(Box<Duty>),
}

/// A message doppel owes the developer about a duty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tell {
    pub duty_id: String,
    pub item_id: Option<String>,
    pub text: String,
    /// It is about to miss its date: the one case that interrupts.
    pub urgent: bool,
}

/// A duty for the frontend (the chat, the project picture, the briefing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DutyView {
    pub id: String,
    pub kind: DutyKind,
    pub state: DutyState,
    pub next_actor: Actor,
    pub title: String,
    pub result: Option<String>,
    pub due_ms: Option<u64>,
    pub retry_at_ms: Option<u64>,
    pub item_id: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub closed_at_ms: Option<u64>,
    pub link: Option<String>,
    pub checked_at_ms: u64,
    pub actions: Vec<&'static str>,
    pub standing: bool,
    /// The live duty standing in for this one ([`covering`]).
    pub covered_by: Option<String>,
    /// An error a log target showed (operate): the target's id and the
    /// error's signature, what ⋯ Show examples asks `doppel_log_samples`
    /// for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
    /// A tidy pass's cleanup proposals, by title, in order: one ⋯ Open a
    /// cleanup PR each, its index the action's `arg`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cleanups: Vec<String>,
}

/// For each live standing duty, the live duty that covers it, if any: one
/// whose kind [`covers_standing`](DutyKind::covers_standing) and whose
/// `anchor.keys` name the standing duty's subject.
#[must_use]
pub fn covering(duties: &[Duty]) -> BTreeMap<String, String> {
    covering_by(duties, DutyKind::covers_standing)
}

fn covering_by(duties: &[Duty], covers: impl Fn(DutyKind) -> bool) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for standing in duties
        .iter()
        .filter(|d| d.state.is_live() && d.kind.standing())
    {
        let cover = duties
            .iter()
            .filter(|c| c.id != standing.id && c.state.is_live() && covers(c.kind))
            .filter(|c| c.anchor.keys.contains(&standing.subject))
            .min_by_key(|c| (c.created_at_ms, c.id.clone()));
        if let Some(cover) = cover {
            map.insert(standing.id.clone(), cover.id.clone());
        }
    }
    map
}

// ---- subjects and ids --------------------------------------------------

/// `d` and ten hex characters, from the kind, the subject and the time.
#[must_use]
pub fn duty_id(kind: DutyKind, subject: &str, now_ms: u64) -> String {
    let mut h = Sha256::new();
    for part in [kind.as_str(), subject, &now_ms.to_string()] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    let hex: String = h.finalize().iter().take(5).fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("d{hex}")
}

/// One obligation per check, worktree and revision:
/// `verify:<worktree>@<head>[+dirty]#<check key>`, or `@unknown` outside
/// git.
#[must_use]
pub fn verify_subject(worktree: &str, revision: Option<&Revision>, check_key: &str) -> String {
    let at = revision.map_or_else(
        || "unknown".to_string(),
        |r| format!("{}{}", r.head, if r.dirty { "+dirty" } else { "" }),
    );
    format!("verify:{worktree}@{at}#{check_key}")
}

/// A fix is owed once per dispatch.
#[must_use]
pub fn fix_subject(item_id: &str, dispatched_at_ms: u64) -> String {
    format!("fix:{item_id}@{dispatched_at_ms}")
}

/// An investigation's decision is owed once per finished report.
#[must_use]
pub fn decision_subject(item_id: &str, finished_ms: u64) -> String {
    format!("decision:{item_id}@{finished_ms}")
}

/// What every claim of a finished turn starts with:
/// `"{session}#{seq}#"`.
#[must_use]
pub fn claim_prefix(session: &str, seq: u64) -> String {
    format!("{session}#{seq}#")
}

/// Whether any verify duty already holds evidence from this finished turn.
/// Then every claim about the turn is skipped, however the check is worded
/// this time: a replay changes nothing.
#[must_use]
pub fn turn_claimed(duties: &[Duty], session: &str, seq: u64) -> bool {
    let prefix = claim_prefix(session, seq);
    duties
        .iter()
        .filter(|d| d.kind == DutyKind::Verify)
        .flat_map(|d| &d.evidence)
        .any(|e| e.claim.as_deref().is_some_and(|c| c.starts_with(&prefix)))
}

/// The revision in `git status --porcelain=v2 --branch
/// --untracked-files=normal`: `# branch.oid` and `# branch.head`; any other
/// line (a change, an untracked file) makes it dirty. `None` before the
/// first commit or when the head is missing.
#[must_use]
pub fn parse_revision(porcelain_v2: &str) -> Option<Revision> {
    let mut head = None;
    let mut branch = String::new();
    let mut dirty = false;
    for line in porcelain_v2.lines() {
        if let Some(rest) = line.strip_prefix("# branch.oid ") {
            let oid = rest.trim();
            head = (oid != "(initial)" && !oid.is_empty()).then(|| oid.to_string());
        } else if let Some(rest) = line.strip_prefix("# branch.head ") {
            let name = rest.trim();
            branch = if name == "(detached)" {
                String::new()
            } else {
                name.to_string()
            };
        } else if !line.starts_with('#') && !line.trim().is_empty() {
            dirty = true;
        }
    }
    Some(Revision {
        branch,
        head: head?,
        dirty,
    })
}

/// One key for one check however a session words it: lowercase, letters,
/// digits and `:._/-` kept, any other mark a space, spaces collapsed, a
/// leading "the" and a trailing "tests", "suite" or "checks" dropped while
/// other words remain, at most 60 characters. "The E2E tests" and "e2e" are
/// one key; a command ("cargo test") stays as it is. A wording it does not
/// join leaves two keys, so a receipt for one never settles the other.
#[must_use]
pub fn check_key(note: &str) -> String {
    let cleaned: String = note
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ':' | '.' | '_' | '/' | '-') {
                c
            } else {
                ' '
            }
        })
        .collect();
    let mut words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.len() > 1 && words[0] == "the" {
        words.remove(0);
    }
    if words.len() > 1 && matches!(words[words.len() - 1], "tests" | "suite" | "checks") {
        words.pop();
    }
    let key = words.join(" ");
    key.chars()
        .take(MAX_CHECK_KEY)
        .collect::<String>()
        .trim_end()
        .to_string()
}

// ---- telling the developer ---------------------------------------------

/// The message a change of a duty owes the developer, if any: when it
/// became blocked on them, or when a live duty came within
/// [`DUE_HORIZON_MS`] of its date and they were not told yet (`urgent`).
/// Never for a condition or a decision: their card, receipt and briefing
/// say it. Never for the work kinds either: their syncs and steps say what
/// they owe themselves ([`work`]).
#[must_use]
pub fn tell(before: Option<&Duty>, after: &Duty, now_ms: u64) -> Option<Tell> {
    if matches!(
        after.kind,
        DutyKind::Condition | DutyKind::Decision | DutyKind::Publish | DutyKind::Other
    ) || work::spec(after.kind).is_some()
    {
        return None;
    }
    let on_developer = |d: &Duty| d.state == DutyState::Blocked && d.next_actor == Actor::Developer;
    let blocked_now = on_developer(after) && !before.is_some_and(on_developer);
    let urgent = after.state.is_live()
        && after.notified_at_ms.is_none()
        && after
            .due_ms
            .is_some_and(|due| due <= now_ms.saturating_add(DUE_HORIZON_MS));
    if !blocked_now && !urgent {
        return None;
    }
    let title = after.title.trim().trim_end_matches('.');
    let text = match after.result.as_deref().map(str::trim) {
        // A release that broke a recipe: its line says it all (exact).
        Some(result) if after.kind == DutyKind::Recipe && !result.is_empty() => result.to_string(),
        Some(result) if !result.is_empty() => format!("{title}. {result}"),
        _ => format!("{title}."),
    };
    Some(Tell {
        duty_id: after.id.clone(),
        item_id: after.item_id.clone(),
        text,
        urgent,
    })
}

// ---- spending ------------------------------------------------------------

/// How badly a paid step needs to run now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaceNeed {
    /// Runs on anything but a spent budget.
    Urgent,
    /// Runs while the pace allows routine work.
    Routine,
    /// Runs only with plenty of the budget left.
    Optional,
}

/// A step that costs model time. `estimate_micros`: `None` when the harness
/// reports no price; it is gated like a priced one, never taken as free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paid {
    pub estimate_micros: Option<u64>,
    pub need: PaceNeed,
}

/// The day's budget as the gate sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// `DoppelService::budget_spent`.
    pub spent: bool,
    pub pace: Pace,
    /// When enough of today's spending ages out to run again
    /// ([`budget_frees_at`]); `None` when unknown.
    pub frees_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendGate {
    Go,
    /// Not now: try again at `retry_at_ms` (unknown: the next poll).
    Defer {
        retry_at_ms: Option<u64>,
        why: String,
    },
    /// Never for this duty.
    Refuse {
        why: String,
    },
}

/// Whether a step of `duty` may start. Only a step marked not paid
/// (`paid == None`, `git` and `gh`) is free: it goes whatever the budget. A
/// paid step is refused when the duty may not spend at all (no caps), would
/// pass its money cap, has used its runs, or was tried three times; an
/// unpriced step needs a run cap, because a money cap cannot bound it. It
/// is deferred while the budget is spent or the pace does not allow its
/// need.
#[must_use]
pub fn spend_gate(duty: &Duty, paid: Option<Paid>, budget: Budget) -> SpendGate {
    let Some(paid) = paid else {
        return SpendGate::Go;
    };
    let refuse = |why: &str| SpendGate::Refuse {
        why: why.to_string(),
    };
    if duty.cost_cap_micros == 0 && duty.run_cap == 0 {
        return refuse("This may not spend.");
    }
    if duty.cost_cap_micros > 0
        && let Some(estimate) = paid.estimate_micros
        && duty.spent_micros.saturating_add(estimate) > duty.cost_cap_micros
    {
        return refuse("Over what this may cost.");
    }
    if duty.cost_cap_micros > 0 && duty.spent_micros >= duty.cost_cap_micros {
        return refuse("Over what this may cost.");
    }
    if duty.run_cap > 0 && duty.runs >= duty.run_cap {
        return refuse("Over what this may cost.");
    }
    if paid.estimate_micros.is_none() && duty.run_cap == 0 {
        return refuse("doppel cannot tell what this would cost.");
    }
    if duty.attempts >= MAX_ATTEMPTS {
        return refuse("Tried three times.");
    }
    if budget.spent || !work::pace_allows(paid.need, budget.pace) {
        return SpendGate::Defer {
            retry_at_ms: budget.frees_at_ms,
            why: work::BUDGET_WAIT.to_string(),
        };
    }
    SpendGate::Go
}

/// When a spent dollar budget frees up again: today's spends (`(at_ms,
/// micros)`, the last 24 hours) are dropped oldest first until the rest is
/// under `budget_micros`; the last one dropped ages out 24 hours after it
/// was spent. `None` with no budget or when it is not spent.
#[must_use]
pub fn budget_frees_at(spends: &[(u64, u64)], budget_micros: u64, now_ms: u64) -> Option<u64> {
    if budget_micros == 0 {
        return None;
    }
    let mut today: Vec<(u64, u64)> = spends
        .iter()
        .copied()
        .filter(|(at, _)| at.saturating_add(DAY_MS) > now_ms)
        .collect();
    today.sort_unstable();
    let mut total: u64 = today.iter().map(|(_, m)| m).sum();
    if total < budget_micros {
        return None;
    }
    for (at, micros) in today {
        total -= micros;
        if total < budget_micros {
            return Some(at + DAY_MS);
        }
    }
    None
}

/// How long a step that could not see its result waits before the next
/// try: 30 minutes, doubling per attempt, at most 6 hours.
#[must_use]
pub fn backoff_ms(attempts: u32) -> u64 {
    let doublings = attempts.saturating_sub(1).min(16);
    BACKOFF_FIRST_MS
        .saturating_mul(1 << doublings)
        .min(BACKOFF_MAX_MS)
}

// ---- reading -------------------------------------------------------------

/// Live duties whose date or next try falls in `[from_ms, to_ms]`, earliest
/// first: what came due while raum was closed. Lateness is read from
/// `due_ms` against the window; it is not stored.
#[must_use]
pub fn due_between(duties: &[Duty], from_ms: u64, to_ms: u64) -> Vec<&Duty> {
    let inside = |t: Option<u64>| t.filter(|t| (from_ms..=to_ms).contains(t));
    let mut found: Vec<(u64, &Duty)> = duties
        .iter()
        .filter(|d| d.state.is_live())
        .filter_map(|d| {
            [inside(d.due_ms), inside(d.retry_at_ms)]
                .into_iter()
                .flatten()
                .min()
                .map(|t| (t, d))
        })
        .collect();
    found.sort_by(|(ta, a), (tb, b)| {
        ta.cmp(tb)
            .then(a.created_at_ms.cmp(&b.created_at_ms))
            .then(a.id.cmp(&b.id))
    });
    found.into_iter().map(|(_, d)| d).collect()
}

/// At most this many lines of what is owed go into a prompt.
pub const MAX_OWED_LINES: usize = 12;

/// The live duties in the order what is owed is shown: the developer's
/// first, then by date, then oldest.
#[must_use]
pub fn owed(duties: &[Duty]) -> Vec<&Duty> {
    let mut live: Vec<&Duty> = duties.iter().filter(|d| d.state.is_live()).collect();
    live.sort_by(|a, b| {
        (a.next_actor != Actor::Developer)
            .cmp(&(b.next_actor != Actor::Developer))
            .then(
                a.due_ms
                    .unwrap_or(u64::MAX)
                    .cmp(&b.due_ms.unwrap_or(u64::MAX)),
            )
            .then(a.created_at_ms.cmp(&b.created_at_ms))
            .then(a.id.cmp(&b.id))
    });
    live
}

/// What is owed in a project, for a chat turn's prompt: one line per live
/// duty in [`owed`] order:
/// `- {who}: {title}{ — result}{ · due …} (since {age})`.
#[must_use]
pub fn owed_lines(duties: &[Duty], now_ms: u64) -> Vec<String> {
    owed(duties)
        .into_iter()
        .take(MAX_OWED_LINES)
        .map(|d| {
            use std::fmt::Write as _;
            let who = match d.next_actor {
                Actor::Developer => "you",
                Actor::Doppel => "doppel",
                Actor::Agent => "an agent",
                Actor::Outside => "others",
            };
            let mut line = format!("- {who}: {}", one_line(&d.title));
            if let Some(result) = d.result.as_deref().filter(|r| !r.trim().is_empty()) {
                let _ = write!(line, " — {}", one_line(result));
            }
            if let Some(due) = d.due_ms {
                if due >= now_ms {
                    let _ = write!(line, " · due in {}", age(due - now_ms));
                } else {
                    let _ = write!(line, " · overdue by {}", age(now_ms - due));
                }
            }
            let _ = write!(
                line,
                " (since {})",
                age(now_ms.saturating_sub(d.created_at_ms))
            );
            line
        })
        .collect()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The string at `path` in a `gh` JSON answer, empty when it is missing or
/// not a string.
#[must_use]
pub fn str_at<'a>(v: &'a serde_json::Value, path: &[&str]) -> &'a str {
    path.iter()
        .try_fold(v, |v, key| v.get(key))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
}

/// A place a model named that code may look at: relative, inside the
/// project, never a credential file.
fn path_ok(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
        && !super::secrets::is_secret_path(std::path::Path::new(path))
}

/// A duty's title on one line, without a closing full stop: what a reason
/// or a line starts with.
fn work_title(duty: &Duty) -> String {
    one_line(&duty.title).trim_end_matches('.').to_string()
}

/// A span as a short age: `5m`, `3h`, `2d`.
#[must_use]
pub fn age(ms: u64) -> String {
    if ms < HOUR_MS {
        format!("{}m", (ms / MINUTE_MS).max(1))
    } else if ms < DAY_MS {
        format!("{}h", ms / HOUR_MS)
    } else {
        format!("{}d", ms / DAY_MS)
    }
}
