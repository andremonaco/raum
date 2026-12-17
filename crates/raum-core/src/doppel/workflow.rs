//! Learned responsibilities (enable-proactive-doppel, tasks 4.1–4.6): doppel
//! notices that the owner keeps asking for the same thing about the same
//! kind of event, asks once whether to do it on its own, and does it from
//! the next such event on, only after their click. One catalog entry for
//! now ([`CATALOG_CI`]): investigate a failure of one CI workflow on the
//! default branch, and stop at the decision.
//!
//! Everything here is pure. `store/workflow.rs` keeps the records,
//! `commands/doppel/workflow.rs` wires them into the heartbeat, the picker
//! and the chat.
//!
//! - **An incident is a condition.** One failing interval of a workflow is
//!   one `duty::condition` duty (`ci:<workflow>`): it opens when CI is seen
//!   failing and closes only when a complete poll sees it pass. What the
//!   watch read about the failing run (repository, workflow and run ids,
//!   commit) is bound to it ([`sync_incidents`]). A rerun, a renamed
//!   display, another poll, a restart or a release tag never makes a second
//!   incident that counts; one that started before identities were
//!   recorded, or whose name two workflows share, is quarantined, and so is
//!   one with no confirmed recovery since the last failure.
//! - **An example is linked by ids, never by words** ([`example_for`]): the
//!   incident, the owner's own request on its card (their click, or their
//!   own typed words with nothing pasted), the investigation they started,
//!   and the decision it ended in. One per incident.
//! - **One question, only where it removes a step** ([`offer_due`]): three
//!   examples of one workflow within 120 days, investigations allowed on
//!   their own in Test, and none of those failures already investigated on
//!   doppel's own. Its evidence is reserved for it ([`reserved_items`]) and
//!   never also counts toward the broader permission question (`trust`).
//! - **Only the owner's click activates it** ([`Responsibility::apply`]),
//!   for failures that start after the click. Nothing here grants a
//!   permission, sets a goal or a date.
//! - **The next failure is investigated once** ([`decide`]): one run per
//!   incident and responsibility, decided again right before it starts. Ask
//!   leaves one Investigate click with the owner, Off does nothing, work
//!   someone already started is followed. The result is a decision; no fix
//!   starts from it, and the incident stays open until CI passes.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::WATCH_CI;
use super::duty::{Duty, DutyKind, DutyState, Evidence, EvidenceSource};
use super::learning::{EPISODE_KEEP_MS, ReplyChoice};
use super::ledger::clip;
use super::model::{Cited, DoppelItem, ItemKind, ItemStatus, Ledger, WorkKind};
use super::select::Candidate;
use super::situation::{Rung, clean_label, day_label};
use crate::config::Autonomy;

#[cfg(test)]
mod tests;

/// The one catalog entry: investigate a default-branch failure of one CI
/// workflow and stop at the decision.
pub const CATALOG_CI: &str = "ci_investigation";
/// Its version. A responsibility accepted under another version matches
/// nothing.
pub const CATALOG_VERSION: u32 = 1;
/// How long an example counts: the episodes' window.
pub const EXAMPLE_WINDOW_MS: u64 = EPISODE_KEEP_MS;
/// Distinct examples before doppel asks.
pub const EXAMPLES_FOR_OFFER: usize = 3;
/// Transitions kept per responsibility, newest last.
const HISTORY_KEEP: usize = 20;
/// A card's title doppel writes for an incident, at most.
const MAX_CARD_TITLE: usize = 120;

/// Why an incident cannot count, in words for the owner.
pub const LEGACY: &str = "it started before raum recorded which workflow and run failed";
pub const SHARED_NAME: &str = "another workflow, or another repository, has the same name";
pub const RERUN: &str = "it is a rerun of a failure already counted";
pub const NO_RECOVERY: &str = "CI was not seen passing since this workflow last failed";
/// Why an owner's action was refused.
pub const STALE: &str = "That changed meanwhile; look at it again.";
pub const NOT_OFFERED: &str = "That is not offered here.";
pub const NOTHING_TO_UNDO: &str = "There is nothing to undo.";

/// Whether `key` is a workflow's fact key on the default branch
/// (`ci:<workflow>`), not on the newest release's tag
/// (`ci:<workflow>@release`).
#[must_use]
pub fn is_branch_key(key: &str) -> bool {
    key.strip_prefix(WATCH_CI)
        .and_then(|rest| rest.strip_prefix(':'))
        .is_some_and(|name| !name.is_empty() && !name.ends_with("@release"))
}

/// The workflow's display name in a branch key.
fn name_of(key: &str) -> &str {
    key.strip_prefix(WATCH_CI)
        .and_then(|rest| rest.strip_prefix(':'))
        .unwrap_or(key)
}

// ---- What the watch read -----------------------------------------------

/// One workflow of one repository, as GitHub identifies it. Names are for
/// display only: two workflows may share one, and one may be renamed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkflowRef {
    /// GitHub's id of the repository (`gh repo view --json id`).
    pub repo_id: String,
    /// `owner/name`, for display.
    pub repo: String,
    /// `workflowDatabaseId`; `0` when GitHub did not say.
    pub workflow_id: u64,
    /// Its name when seen, for display.
    pub workflow: String,
    /// The default branch it ran on.
    pub branch: String,
}

impl WorkflowRef {
    /// What a responsibility is scoped to: the repository and the
    /// workflow, by id.
    #[must_use]
    pub fn scope(&self) -> String {
        format!("{}#{}", self.repo_id, self.workflow_id)
    }

    /// Both ids are known.
    #[must_use]
    pub fn known(&self) -> bool {
        !self.repo_id.is_empty() && self.workflow_id != 0
    }

    /// `` `ci` `` for a sentence; the name cleaned of backticks.
    #[must_use]
    pub fn label(&self) -> String {
        format!("`{}`", clean_label(&self.workflow))
    }

    /// `` `main` ``.
    #[must_use]
    pub fn branch_label(&self) -> String {
        format!("`{}`", clean_label(&self.branch))
    }
}

/// One workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunRef {
    /// `databaseId`: a rerun keeps it.
    pub run_id: u64,
    pub head_sha: String,
    pub url: String,
    /// What started it (`push`, `schedule`, …).
    pub event: String,
}

impl RunRef {
    /// The first seven characters of the commit.
    #[must_use]
    pub fn short_sha(&self) -> &str {
        self.head_sha.get(..7).unwrap_or(&self.head_sha)
    }
}

/// What the CI watch could tell about one workflow's newest finished run on
/// the default branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    Run {
        workflow: WorkflowRef,
        run: RunRef,
        failing: bool,
    },
    /// It cannot be told which workflow or run this is; why, for the owner.
    Ambiguous { why: String },
}

/// What one complete-enough CI poll read about the default branch: per
/// workflow fact key (`ci:<name>`), its newest finished run. A workflow
/// with no finished run in the poll's window is absent: unknown, not
/// passing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CiObservation {
    pub repo_id: String,
    pub repo: String,
    pub default_branch: String,
    pub workflows: BTreeMap<String, Seen>,
}

// ---- Incidents -----------------------------------------------------------

/// Where an incident stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentState {
    /// Its condition is live: CI still fails.
    #[default]
    Open,
    /// A complete poll saw it pass: its condition is done.
    Recovered,
    /// Its condition was dropped (the watch switched off) or is gone: not
    /// a recovery.
    Dropped,
}

impl IncidentState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Recovered => "recovered",
            Self::Dropped => "dropped",
        }
    }
}

/// One failing interval of one workflow on the default branch: a condition
/// duty with what the watch read about the run that failed.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Incident {
    /// The condition duty's id.
    pub id: String,
    /// Its fact key, `ci:<workflow>`.
    pub key: String,
    pub workflow: WorkflowRef,
    /// The run that was failing when it was bound.
    pub run: RunRef,
    /// When the condition opened.
    pub opened_at_ms: u64,
    pub bound_at_ms: u64,
    pub state: IncidentState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at_ms: Option<u64>,
    /// Why it cannot count as an example or match a responsibility.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quarantine: Option<String>,
}

impl Incident {
    /// It may count as an example and match a responsibility.
    #[must_use]
    pub fn counts(&self) -> bool {
        self.quarantine.is_none() && self.workflow.known()
    }

    /// `at_ms` falls within it.
    #[must_use]
    pub fn covers(&self, at_ms: u64, now_ms: u64) -> bool {
        self.opened_at_ms <= at_ms && at_ms <= self.closed_at_ms.unwrap_or(now_ms)
    }
}

/// What [`sync_incidents`] changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncidentChange {
    /// A live condition gets its run.
    Bind(Box<Incident>),
    /// Its condition closed.
    Close {
        id: String,
        state: IncidentState,
        at_ms: u64,
    },
    /// It can no longer be told apart.
    Quarantine { id: String, why: String },
}

/// Bring the incidents up to the conditions and what the CI watch read
/// this beat (`None`: CI was not read).
///
/// - An open incident closes with its condition: done is a recovery,
///   dropped or gone is not.
/// - A live default-branch condition without an incident gets one when the
///   watch saw its workflow's newest finished run fail. It is quarantined
///   when the condition opened before `capture_since_ms` (the first
///   recorded poll), when that run already made an incident (a rerun), when
///   the workflow's last incident did not recover, or when the name cannot
///   be told apart.
/// - An open incident whose name now reads as another workflow (or another
///   repository) is quarantined.
pub fn sync_incidents(
    observed: Option<&CiObservation>,
    conditions: &[Duty],
    incidents: &[Incident],
    capture_since_ms: u64,
    now_ms: u64,
) -> Vec<IncidentChange> {
    let mut changes = Vec::new();
    let mut known: Vec<Incident> = incidents.to_vec();
    for incident in known.iter_mut().filter(|i| i.state == IncidentState::Open) {
        let closed = match conditions.iter().find(|d| d.id == incident.id) {
            Some(d) if d.state.is_live() => None,
            Some(d) if d.state == DutyState::Done => {
                Some((IncidentState::Recovered, d.closed_at_ms.unwrap_or(now_ms)))
            }
            Some(d) => Some((IncidentState::Dropped, d.closed_at_ms.unwrap_or(now_ms))),
            None => Some((IncidentState::Dropped, now_ms)),
        };
        if let Some((state, at_ms)) = closed {
            incident.state = state;
            incident.closed_at_ms = Some(at_ms);
            changes.push(IncidentChange::Close {
                id: incident.id.clone(),
                state,
                at_ms,
            });
        }
    }
    let Some(observed) = observed else {
        return changes;
    };
    for incident in known
        .iter_mut()
        .filter(|i| i.state == IncidentState::Open && i.quarantine.is_none())
    {
        let drifted = match observed.workflows.get(&incident.key) {
            Some(Seen::Ambiguous { .. }) => true,
            Some(Seen::Run { workflow, .. }) => workflow.scope() != incident.workflow.scope(),
            None => false,
        };
        if drifted {
            incident.quarantine = Some(SHARED_NAME.to_string());
            changes.push(IncidentChange::Quarantine {
                id: incident.id.clone(),
                why: SHARED_NAME.to_string(),
            });
        }
    }
    let mut live: Vec<&Duty> = conditions
        .iter()
        .filter(|d| d.kind == DutyKind::Condition && d.state.is_live())
        .filter(|d| is_branch_key(&d.subject))
        .collect();
    live.sort_by(|a, b| (a.created_at_ms, &a.id).cmp(&(b.created_at_ms, &b.id)));
    for duty in live {
        if known.iter().any(|i| i.id == duty.id) {
            continue;
        }
        let Some(seen) = observed.workflows.get(&duty.subject) else {
            continue;
        };
        let (workflow, run, quarantine) = match seen {
            Seen::Run { failing: false, .. } => continue,
            Seen::Ambiguous { why } => (
                WorkflowRef {
                    repo_id: observed.repo_id.clone(),
                    repo: observed.repo.clone(),
                    workflow_id: 0,
                    workflow: name_of(&duty.subject).to_string(),
                    branch: observed.default_branch.clone(),
                },
                RunRef::default(),
                Some(why.clone()),
            ),
            Seen::Run {
                workflow,
                run,
                failing: true,
            } => {
                let previous = known
                    .iter()
                    .filter(|i| i.workflow.known() && i.workflow.scope() == workflow.scope())
                    .max_by(|a, b| (a.opened_at_ms, &a.id).cmp(&(b.opened_at_ms, &b.id)));
                let quarantine = if !workflow.known() {
                    Some(SHARED_NAME)
                } else if duty.created_at_ms < capture_since_ms {
                    Some(LEGACY)
                } else if known
                    .iter()
                    .any(|i| i.workflow.scope() == workflow.scope() && i.run.run_id == run.run_id)
                {
                    Some(RERUN)
                } else if previous.is_some_and(|p| p.state != IncidentState::Recovered) {
                    Some(NO_RECOVERY)
                } else {
                    None
                };
                (
                    workflow.clone(),
                    run.clone(),
                    quarantine.map(str::to_string),
                )
            }
        };
        let incident = Incident {
            id: duty.id.clone(),
            key: duty.subject.clone(),
            workflow,
            run,
            opened_at_ms: duty.created_at_ms,
            bound_at_ms: now_ms,
            state: IncidentState::Open,
            closed_at_ms: None,
            quarantine,
        };
        known.push(incident.clone());
        changes.push(IncidentChange::Bind(Box::new(incident)));
    }
    changes
}

// ---- Examples ----------------------------------------------------------

/// What became of an example.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    /// It may count toward a question.
    #[default]
    Eligible,
    /// Shown in a question not answered yet: reserved for it.
    Offered,
    /// Its question was accepted: used up.
    Adopted,
    /// Its question was declined.
    Declined,
    /// The owner said to forget the pattern: it never counts again.
    Forgotten,
    /// What made it an example no longer holds (the request was undone).
    Withdrawn,
}

impl Disposition {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eligible => "eligible",
            Self::Offered => "offered",
            Self::Adopted => "adopted",
            Self::Declined => "declined",
            Self::Forgotten => "forgotten",
            Self::Withdrawn => "withdrawn",
        }
    }

    /// It belongs to a question doppel asked (answered or not): its card
    /// never also counts toward the broader permission question.
    #[must_use]
    pub fn reserved(self) -> bool {
        matches!(
            self,
            Self::Offered | Self::Adopted | Self::Declined | Self::Forgotten
        )
    }
}

/// One incident the owner had investigated themselves, by ids and dates
/// only: no prompt, report or message text is copied here.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Example {
    pub incident_id: String,
    pub workflow: WorkflowRef,
    pub run: RunRef,
    pub failed_at_ms: u64,
    /// Their click (`E<id>`) or their own message (`S<seq>`).
    pub request: Option<Cited>,
    pub requested_at_ms: u64,
    /// The card it was asked on.
    pub item_id: String,
    /// The decision duty the investigation opened.
    pub decision_id: String,
    pub decided_at_ms: u64,
    /// `fix`, `ask`, `unfounded` or `none`, as code read the decision.
    pub verdict: String,
    pub expires_at_ms: u64,
    pub disposition: Disposition,
    /// The question it is shown in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offer_id: Option<String>,
}

impl Example {
    /// It is in its window and what made it an example still holds.
    #[must_use]
    pub fn valid(&self, withdrawn: &BTreeSet<Cited>, now_ms: u64) -> bool {
        self.expires_at_ms > now_ms
            && self.disposition != Disposition::Withdrawn
            && self.request.is_some_and(|r| !withdrawn.contains(&r))
    }
}

/// A request the owner made on a card, verified by code: a click of theirs,
/// or a start their own typed message applied without a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerRequest {
    pub cited: Cited,
    pub at_ms: u64,
}

/// Why a finished investigation is no example.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoExample {
    /// doppel started it, not the owner.
    Autonomous,
    /// The card came from text written outside the project.
    Outside,
    /// The card is not about one default-branch workflow.
    NotCi,
    /// No verified request of the owner on the card.
    NoRequest,
    /// No incident of its workflow covers the request.
    NoIncident,
    /// The incident cannot count.
    Quarantined(String),
    /// No decision came of it.
    Unfinished,
}

/// One investigation of a card that just finished, with what code knows
/// about it.
#[derive(Debug, Clone, Copy)]
pub struct Investigation<'a> {
    pub item: &'a DoppelItem,
    /// The owner started it (`DoppelService::research`'s `manual`).
    pub manual: bool,
    pub incidents: &'a [Incident],
    /// The newest decision duty of the card.
    pub decision: Option<&'a Duty>,
    /// The owner's verified requests on the card.
    pub requests: &'a [OwnerRequest],
    pub now_ms: u64,
}

/// The example a finished investigation makes, linked by ids: the
/// incident of the card's workflow covering the owner's newest request
/// before the decision, that request, and the decision. Never from a run
/// doppel started, a card from outside text, an incident that cannot
/// count, or an investigation without a decision.
pub fn example_for(inv: &Investigation<'_>) -> Result<Example, NoExample> {
    if !inv.manual {
        return Err(NoExample::Autonomous);
    }
    let item = inv.item;
    if item.outside_input {
        return Err(NoExample::Outside);
    }
    let keys: Vec<&String> = item.sources.iter().filter(|s| is_branch_key(s)).collect();
    let [key] = keys.as_slice() else {
        return Err(NoExample::NotCi);
    };
    let decision = inv
        .decision
        .filter(|d| d.kind == DutyKind::Decision && d.item_id.as_deref() == Some(item.id.as_str()))
        .ok_or(NoExample::Unfinished)?;
    let decided_at = decision.created_at_ms;
    let before: Vec<&OwnerRequest> = inv
        .requests
        .iter()
        .filter(|r| r.at_ms <= decided_at)
        .collect();
    if before.is_empty() {
        return Err(NoExample::NoRequest);
    }
    let (request, incident) = before
        .iter()
        .filter_map(|r| {
            inv.incidents
                .iter()
                .find(|i| &i.key == *key && i.covers(r.at_ms, inv.now_ms))
                .map(|i| (*r, i))
        })
        .max_by_key(|(r, _)| (r.at_ms, r.cited))
        .ok_or(NoExample::NoIncident)?;
    if !incident.counts() {
        return Err(NoExample::Quarantined(
            incident
                .quarantine
                .clone()
                .unwrap_or_else(|| SHARED_NAME.to_string()),
        ));
    }
    Ok(Example {
        incident_id: incident.id.clone(),
        workflow: incident.workflow.clone(),
        run: incident.run.clone(),
        failed_at_ms: incident.opened_at_ms,
        request: Some(request.cited),
        requested_at_ms: request.at_ms,
        item_id: item.id.clone(),
        decision_id: decision.id.clone(),
        decided_at_ms: decided_at,
        verdict: verdict_of(decision).to_string(),
        expires_at_ms: incident.opened_at_ms.saturating_add(EXAMPLE_WINDOW_MS),
        disposition: Disposition::Eligible,
        offer_id: None,
    })
}

/// What a decision duty decided, from the evidence line code wrote
/// (`duty::decision`): `fix`, `ask`, `unfounded` or `none`.
#[must_use]
pub fn verdict_of(decision: &Duty) -> &'static str {
    let text = decision
        .evidence
        .iter()
        .find(|e| e.source == EvidenceSource::Research)
        .map_or("", |e| e.text.as_str());
    for verdict in ["fix", "ask", "unfounded"] {
        if text.starts_with(&format!("The report decided {verdict}:")) {
            return verdict;
        }
    }
    "none"
}

fn verdict_words(verdict: &str) -> &'static str {
    match verdict {
        "fix" => "worth fixing",
        "ask" => "a question for you",
        "unfounded" => "not a real problem",
        _ => "no decision",
    }
}

/// The cards of examples that belong to a question doppel asked: the
/// broader permission question (`trust::permission_offers_reserving`)
/// does not count them again.
#[must_use]
pub fn reserved_items(examples: &[Example]) -> BTreeSet<String> {
    examples
        .iter()
        .filter(|e| e.disposition.reserved())
        .map(|e| e.item_id.clone())
        .collect()
}

// ---- Responsibilities ---------------------------------------------------

/// Where a responsibility stands. One row per catalog entry and workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The question is asked; nothing runs.
    #[default]
    Offered,
    /// Accepted: future failures are investigated.
    Active,
    /// The owner said no: quiet until they reopen it.
    Declined,
    /// The owner stopped it: quiet until they reopen it.
    Stopped,
    /// The owner said to forget it: a new question needs new examples.
    Forgotten,
    /// Code took the question back: not enough of its evidence holds.
    Withdrawn,
}

impl Status {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Offered => "offered",
            Self::Active => "active",
            Self::Declined => "declined",
            Self::Stopped => "stopped",
            Self::Forgotten => "forgotten",
            Self::Withdrawn => "withdrawn",
        }
    }

    /// No new question is asked for its workflow.
    #[must_use]
    pub fn blocks_offer(self) -> bool {
        matches!(
            self,
            Self::Offered | Self::Active | Self::Declined | Self::Stopped
        )
    }
}

/// What the owner does to a responsibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponsibilityAction {
    /// Yes to the question.
    Adopt,
    /// No to the question.
    Decline,
    /// No more investigations on its own.
    Stop,
    /// Ask the question again.
    Reopen,
    /// Take back the last answer.
    Undo,
    /// Forget the pattern and its examples.
    Forget,
}

impl ResponsibilityAction {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Adopt => "adopt",
            Self::Decline => "decline",
            Self::Stop => "stop",
            Self::Reopen => "reopen",
            Self::Undo => "undo",
            Self::Forget => "forget",
        }
    }
}

/// One change of a responsibility: its receipt.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Transition {
    /// `offer`, `withdraw` (code), or a [`ResponsibilityAction`].
    pub action: String,
    /// The owner's click, not code.
    pub owner: bool,
    pub from: Option<Status>,
    pub to: Status,
    pub at_ms: u64,
    /// The revision it made.
    pub revision: u32,
}

/// One workflow doppel asked about, or was given to investigate on its own.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Responsibility {
    pub id: String,
    pub catalog: String,
    pub version: u32,
    /// What it matches: this workflow of this repository, by id.
    pub workflow: WorkflowRef,
    pub status: Status,
    /// Every change counts it up; an owner's action names the revision it
    /// saw.
    pub revision: u32,
    /// The question being, or last, asked.
    pub offer_id: String,
    pub offered_at_ms: u64,
    /// That question in words, written by code.
    pub question: String,
    /// The thread message that asks it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_seq: Option<u64>,
    /// While active: only failures that start after this match.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_since_ms: Option<u64>,
    /// The incidents of the question's examples.
    pub examples: Vec<String>,
    pub history: Vec<Transition>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// What the store did with an owner's action on a responsibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answered {
    /// Applied: the row as it stands now, and the receipt.
    Done {
        row: Box<Responsibility>,
        transition: Transition,
    },
    /// Not applied; why, in words.
    Refused(&'static str),
    /// No such responsibility.
    Missing,
}

/// What a project keeps beside its rows (`workflow_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkflowState {
    /// When the CI watch first recorded identities here: a condition that
    /// opened before it is [`LEGACY`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_since_ms: Option<u64>,
    /// The owner's reply detail for this project and what they forgot.
    pub reply: ReplyChoice,
}

/// A question that is due: a workflow and the examples it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOffer {
    pub workflow: WorkflowRef,
    /// The newest [`EXAMPLES_FOR_OFFER`], oldest first.
    pub examples: Vec<Example>,
}

fn responsibility_id(workflow: &WorkflowRef, now_ms: u64) -> String {
    let mut h = Sha256::new();
    for part in [CATALOG_CI, workflow.scope().as_str(), &now_ms.to_string()] {
        h.update(part.as_bytes());
        h.update([0]);
    }
    let digest = h.finalize();
    digest.iter().take(5).fold(String::from("w"), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

impl Responsibility {
    /// The question `offer` asks, as a new row or as the next revision of
    /// `previous` (one forgotten or withdrawn before).
    #[must_use]
    pub fn offered(
        offer: &NewOffer,
        question: String,
        previous: Option<&Responsibility>,
        now_ms: u64,
    ) -> Self {
        let mut row = previous.cloned().unwrap_or_else(|| Self {
            id: responsibility_id(&offer.workflow, now_ms),
            catalog: CATALOG_CI.to_string(),
            created_at_ms: now_ms,
            ..Self::default()
        });
        let from = previous.map(|p| p.status);
        row.version = CATALOG_VERSION;
        row.workflow = offer.workflow.clone();
        row.question = question;
        row.examples = offer
            .examples
            .iter()
            .map(|e| e.incident_id.clone())
            .collect();
        row.status = Status::Offered;
        row.active_since_ms = None;
        row.record("offer", false, from, now_ms);
        row.offer_id = format!("{}.{}", row.id, row.revision);
        row.offered_at_ms = now_ms;
        row.message_seq = None;
        row
    }

    fn record(
        &mut self,
        action: &str,
        owner: bool,
        from: Option<Status>,
        now_ms: u64,
    ) -> Transition {
        self.revision += 1;
        self.updated_at_ms = now_ms;
        let transition = Transition {
            action: action.to_string(),
            owner,
            from,
            to: self.status,
            at_ms: now_ms,
            revision: self.revision,
        };
        self.history.push(transition.clone());
        let excess = self.history.len().saturating_sub(HISTORY_KEEP);
        self.history.drain(..excess);
        transition
    }

    /// Code takes an unanswered question back.
    pub fn withdraw(&mut self, now_ms: u64) -> Transition {
        let from = self.status;
        self.status = Status::Withdrawn;
        self.active_since_ms = None;
        self.record("withdraw", false, Some(from), now_ms)
    }

    /// The owner's `action`, when it is offered in this state and
    /// `expected` (the revision they saw, when given) is still current.
    /// Accepting starts nothing: only failures after it match.
    pub fn apply(
        &mut self,
        action: ResponsibilityAction,
        expected: Option<u32>,
        now_ms: u64,
    ) -> Result<Transition, &'static str> {
        use ResponsibilityAction as A;
        if expected.is_some_and(|r| r != self.revision) {
            return Err(STALE);
        }
        let from = self.status;
        let to = match (action, from) {
            (A::Undo, _) => return self.undo(now_ms),
            (A::Adopt, Status::Offered) => Status::Active,
            (A::Decline, Status::Offered) => Status::Declined,
            (A::Stop, Status::Active) => Status::Stopped,
            (A::Reopen, Status::Declined | Status::Stopped) => Status::Offered,
            (A::Forget, s) if s != Status::Forgotten && s != Status::Withdrawn => Status::Forgotten,
            _ => return Err(NOT_OFFERED),
        };
        self.status = to;
        self.active_since_ms = (to == Status::Active).then_some(now_ms);
        let transition = self.record(action.as_str(), true, Some(from), now_ms);
        if to == Status::Offered {
            // Asked again: a question of its own, posted anew.
            self.offer_id = format!("{}.{}", self.id, self.revision);
            self.offered_at_ms = now_ms;
            self.message_seq = None;
        }
        Ok(transition)
    }

    /// Whether the owner's last change can be taken back: it is the last
    /// change, and not a forget or an undo.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.history.last().is_some_and(|t| {
            t.owner && t.action != "undo" && t.action != "forget" && t.to == self.status
        })
    }

    /// Take back the owner's last change. Back to active starts from now:
    /// failures while it was stopped stay the owner's.
    fn undo(&mut self, now_ms: u64) -> Result<Transition, &'static str> {
        if !self.can_undo() {
            return Err(NOTHING_TO_UNDO);
        }
        let last = self.history.last().cloned().ok_or(NOTHING_TO_UNDO)?;
        let to = last.from.ok_or(NOTHING_TO_UNDO)?;
        let from = self.status;
        self.status = to;
        self.active_since_ms = (to == Status::Active).then_some(now_ms);
        Ok(self.record("undo", true, Some(from), now_ms))
    }

    /// The actions its menu offers.
    #[must_use]
    pub fn actions(&self) -> Vec<&'static str> {
        use ResponsibilityAction as A;
        let mut out: Vec<&'static str> = match self.status {
            Status::Offered => vec![A::Adopt.as_str(), A::Decline.as_str()],
            Status::Active => vec![A::Stop.as_str()],
            Status::Declined | Status::Stopped => vec![A::Reopen.as_str()],
            Status::Forgotten | Status::Withdrawn => Vec::new(),
        };
        if self.can_undo() {
            out.push(A::Undo.as_str());
        }
        if !matches!(self.status, Status::Forgotten | Status::Withdrawn) {
            out.push(A::Forget.as_str());
        }
        out
    }
}

/// What an offer's examples become when its responsibility moves to `to`;
/// `None`: they stay as they are. Forgetting reaches every example of the
/// workflow, not only the offer's (the store does that).
#[must_use]
pub fn disposition_for(to: Status) -> Option<Disposition> {
    match to {
        Status::Offered => Some(Disposition::Offered),
        Status::Active | Status::Stopped => Some(Disposition::Adopted),
        Status::Declined => Some(Disposition::Declined),
        Status::Forgotten => Some(Disposition::Forgotten),
        Status::Withdrawn => None,
    }
}

/// What [`offer_due`] weighs for one project.
#[derive(Debug, Clone, Copy)]
pub struct OfferCheck<'a> {
    pub examples: &'a [Example],
    pub responsibilities: &'a [Responsibility],
    /// Investigations doppel may start on its own in Test
    /// (`DoppelConfig::research_for(WorkStage::Test)`).
    pub research: Autonomy,
    /// doppel is on for the project, not paused, and its CI watch runs.
    pub on: bool,
    /// Investigations doppel started on its own, as `(workflow scope,
    /// when)`.
    pub own_starts: &'a [(String, u64)],
    /// Requests that no longer hold (an undone start).
    pub withdrawn: &'a BTreeSet<Cited>,
    pub now_ms: u64,
}

/// The one question due in a project, if any: a workflow with at least
/// [`EXAMPLES_FOR_OFFER`] valid, unreserved examples of distinct incidents,
/// where investigations may start on their own, no question about it is
/// open, accepted, declined or stopped, and doppel did not investigate one
/// of its failures on its own since the oldest of them (then nothing would
/// be saved). The newest examples are shown.
#[must_use]
pub fn offer_due(check: &OfferCheck<'_>) -> Option<NewOffer> {
    if !check.on || check.research != Autonomy::Auto {
        return None;
    }
    let mut by_scope: BTreeMap<String, Vec<&Example>> = BTreeMap::new();
    for example in check.examples.iter().filter(|e| {
        e.disposition == Disposition::Eligible
            && e.workflow.known()
            && e.valid(check.withdrawn, check.now_ms)
    }) {
        by_scope
            .entry(example.workflow.scope())
            .or_default()
            .push(example);
    }
    let mut due: Vec<NewOffer> = Vec::new();
    for (scope, mut examples) in by_scope {
        if examples.len() < EXAMPLES_FOR_OFFER {
            continue;
        }
        let blocked = check.responsibilities.iter().any(|r| {
            r.catalog == CATALOG_CI && r.workflow.scope() == scope && r.status.blocks_offer()
        });
        if blocked {
            continue;
        }
        examples.sort_by(|a, b| {
            (a.failed_at_ms, &a.incident_id).cmp(&(b.failed_at_ms, &b.incident_id))
        });
        let shown: Vec<Example> = examples[examples.len() - EXAMPLES_FOR_OFFER..]
            .iter()
            .map(|e| (*e).clone())
            .collect();
        let oldest = shown[0].failed_at_ms;
        let automatic = check
            .own_starts
            .iter()
            .any(|(s, at)| *s == scope && *at >= oldest);
        if automatic {
            continue;
        }
        due.push(NewOffer {
            workflow: shown[shown.len() - 1].workflow.clone(),
            examples: shown,
        });
    }
    due.into_iter().max_by(|a, b| {
        let newest = |o: &NewOffer| o.examples.last().map_or(0, |e| e.failed_at_ms);
        (newest(a), b.workflow.scope()).cmp(&(newest(b), a.workflow.scope()))
    })
}

/// The incidents of `responsibility`'s question whose examples still hold,
/// when fewer than [`EXAMPLES_FOR_OFFER`] do and the question is still
/// open: then code takes it back.
#[must_use]
pub fn withdraw_due(
    responsibility: &Responsibility,
    examples: &[Example],
    withdrawn: &BTreeSet<Cited>,
    now_ms: u64,
) -> Option<Vec<String>> {
    if responsibility.status != Status::Offered {
        return None;
    }
    let holding: Vec<String> = responsibility
        .examples
        .iter()
        .filter(|id| {
            examples
                .iter()
                .any(|e| &e.incident_id == *id && e.valid(withdrawn, now_ms))
        })
        .cloned()
        .collect();
    (holding.len() < EXAMPLES_FOR_OFFER).then_some(holding)
}

/// How the question is worded.
#[derive(Debug, Clone, Copy)]
pub struct Wording<'a> {
    pub project: &'a str,
    pub now_ms: u64,
    pub offset_min: i32,
    /// What an investigation typically cost here, when known.
    pub typical_cost_usd: Option<f64>,
}

/// The question, written by code from the stored examples: the project,
/// the trigger, the three dated examples, the work, its cost and where it
/// stops.
#[must_use]
pub fn offer_question(offer: &NewOffer, w: &Wording<'_>) -> String {
    let day = |ms: u64| day_label(ms, w.now_ms, w.offset_min);
    let mut seen: Vec<String> = offer
        .examples
        .iter()
        .map(|e| {
            format!(
                "{} (run {}, commit {}, {})",
                day(e.failed_at_ms),
                e.run.run_id,
                e.run.short_sha(),
                verdict_words(&e.verdict)
            )
        })
        .collect();
    let last = seen.pop().unwrap_or_default();
    let listed = if seen.is_empty() {
        last
    } else {
        format!("{} and {last}", seen.join(", "))
    };
    let cost = match w.typical_cost_usd {
        Some(usd) if usd > 0.0 => {
            format!(", about ${usd:.2} each judging by recent investigations here")
        }
        _ => ", its cost unknown until it runs".to_string(),
    };
    format!(
        "In {project}, you asked me to investigate failures of {workflow} on {branch} {n} \
         times: {listed}. Should I investigate its next failures on {branch} on my own? Each \
         would be one read-only investigation{cost}, within your daily budget, and its decision \
         goes on the failure. I stop there: I fix nothing, and the failure stays open until CI \
         passes again. Failures before your answer stay yours.",
        project = w.project,
        workflow = offer.workflow.label(),
        branch = offer.workflow.branch_label(),
        n = offer.examples.len(),
    )
}

// ---- The next failure ----------------------------------------------------

/// Whether `responsibility` covers `incident`: it is active under this
/// catalog version, the incident counts, is open, belongs to the same
/// repository and workflow, and started after the owner accepted.
#[must_use]
pub fn matches(responsibility: &Responsibility, incident: &Incident) -> bool {
    responsibility.status == Status::Active
        && responsibility.catalog == CATALOG_CI
        && responsibility.version == CATALOG_VERSION
        && incident.counts()
        && incident.state == IncidentState::Open
        && is_branch_key(&incident.key)
        && incident.workflow.scope() == responsibility.workflow.scope()
        && responsibility
            .active_since_ms
            .is_some_and(|since| incident.opened_at_ms > since)
}

/// The responsibility covering the condition duty `duty_id`, with its
/// incident.
#[must_use]
pub fn owner_of<'a>(
    responsibilities: &'a [Responsibility],
    incidents: &'a [Incident],
    duty_id: &str,
) -> Option<(&'a Responsibility, &'a Incident)> {
    let incident = incidents.iter().find(|i| i.id == duty_id)?;
    responsibilities
        .iter()
        .find(|r| matches(r, incident))
        .map(|r| (r, incident))
}

/// Where one investigation of one incident stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// Taken; it starts next.
    #[default]
    Reserved,
    /// The investigation is running.
    Started,
    /// Investigations wait for a click: one Investigate is left with the
    /// owner.
    HandedOff,
    /// Investigations are off: nothing.
    Withheld,
    /// Someone else's work covers it.
    Followed,
    /// The owner turned this report down before.
    Left,
    /// Its decision is in.
    Finished,
    /// Stopped before it started.
    Cancelled,
    /// It could not start (budget, harness, …); nothing is retried on its
    /// own.
    Skipped,
}

impl RunState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Started => "started",
            Self::HandedOff => "handed_off",
            Self::Withheld => "withheld",
            Self::Followed => "followed",
            Self::Left => "left",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
        }
    }
}

/// One responsibility's one investigation of one incident: at most one
/// row per pair, ever (the store's key), so a second delivery of the same
/// failure, a restart or a retry starts nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkflowRun {
    pub responsibility_id: String,
    pub incident_id: String,
    /// The responsibility's revision when it was taken.
    pub revision: u32,
    pub state: RunState,
    /// The shared investigation attempt, once selected for launch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision_id: Option<String>,
    /// Why, in words, when it did not run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

impl WorkflowRun {
    #[must_use]
    pub fn new(
        responsibility: &Responsibility,
        incident: &Incident,
        state: RunState,
        now_ms: u64,
    ) -> Self {
        Self {
            responsibility_id: responsibility.id.clone(),
            incident_id: incident.id.clone(),
            revision: responsibility.revision,
            state,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            ..Self::default()
        }
    }
}

/// What to do about one matching incident now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dispatch {
    /// Start one read-only investigation on its own.
    Investigate,
    /// Leave one Investigate click on the failure's card; spend nothing.
    Handoff,
    /// Investigations are off: neither run nor offer it.
    Withhold,
    /// Someone's work already covers it: follow that.
    Follow(&'static str),
    /// The owner turned this report down: leave it.
    Leave,
    /// Not now; why.
    Wait(&'static str),
    /// Nothing to do: no match, or this incident was already taken.
    Nothing,
}

pub const PAUSED: &str = "doppel is paused or off here";
pub const BUDGET: &str = "the budget holds it back";
pub const INVESTIGATED: &str = "an investigation of this failure already ran or runs";
pub const SESSION: &str = "a session is working on this failure";
pub const FIXING: &str = "a fix of this failure is under way";

/// Everything [`decide`] weighs, read again right before a start.
#[derive(Debug, Clone, Copy)]
pub struct DispatchFacts<'a> {
    pub responsibility: &'a Responsibility,
    pub incident: &'a Incident,
    /// The run already taken for this pair, if any.
    pub run: Option<&'a WorkflowRun>,
    /// `research_for(WorkStage::Test)` now.
    pub research: Autonomy,
    /// doppel is on for the project and not paused; its CI watch runs.
    pub on: bool,
    /// The live card about the incident's key, if any.
    pub card: Option<&'a DoppelItem>,
    /// An investigation of this incident ran or runs (a decision of its
    /// card since it opened, or one in flight).
    pub investigated: bool,
    /// A live fix duty follows the key.
    pub fix_live: bool,
    /// The owner turned a card about the key down and none is live.
    pub turned_down: bool,
    /// Budget and pace allow a paid start.
    pub budget_ok: bool,
}

/// What to do about one incident, decided from the current state, in this
/// order: only a match never taken before; nothing while paused; nothing
/// at all where investigations are off; follow what already covers it;
/// leave what the owner turned down; a click for the owner where
/// investigations wait for one (or the card came from outside text); wait
/// for the budget; else investigate.
#[must_use]
pub fn decide(f: &DispatchFacts<'_>) -> Dispatch {
    if !matches(f.responsibility, f.incident) || f.run.is_some() {
        return Dispatch::Nothing;
    }
    if !f.on {
        return Dispatch::Wait(PAUSED);
    }
    if f.research == Autonomy::Off {
        return Dispatch::Withhold;
    }
    if f.investigated || f.card.is_some_and(|c| c.research_running) {
        return Dispatch::Follow(INVESTIGATED);
    }
    if f.card
        .is_some_and(|c| matches!(c.status, ItemStatus::Claimed | ItemStatus::Landed))
    {
        return Dispatch::Follow(SESSION);
    }
    if f.fix_live {
        return Dispatch::Follow(FIXING);
    }
    if f.turned_down {
        return Dispatch::Leave;
    }
    if f.research == Autonomy::Ask || f.card.is_some_and(|c| c.outside_input) {
        return Dispatch::Handoff;
    }
    if !f.budget_ok {
        return Dispatch::Wait(BUDGET);
    }
    Dispatch::Investigate
}

/// The picker's entries for the matching incidents nobody took yet: due
/// work the owner accepted, one per incident, with a reason made of the
/// workflow's name and a date.
#[must_use]
pub fn candidates(
    responsibilities: &[Responsibility],
    incidents: &[Incident],
    runs: &[WorkflowRun],
    now_ms: u64,
    offset_min: i32,
) -> Vec<Candidate> {
    let mut out = Vec::new();
    for incident in incidents {
        let Some(responsibility) = responsibilities.iter().find(|r| matches(r, incident)) else {
            continue;
        };
        let taken = runs
            .iter()
            .any(|r| r.responsibility_id == responsibility.id && r.incident_id == incident.id);
        if taken {
            continue;
        }
        let day = day_label(incident.opened_at_ms, now_ms, offset_min);
        let what = format!(
            "failures of {} on {}",
            incident.workflow.label(),
            incident.workflow.branch_label()
        );
        out.push(Candidate {
            duty_id: incident.id.clone(),
            rung: Rung::Demand,
            kind: WorkKind::Maintain,
            reason: format!("you asked me to investigate {what}; it failed on {day}"),
            because: format!(
                "the developer asked doppel to investigate {what} on its own; it failed on {day}"
            ),
            due_ms: Some(incident.opened_at_ms),
            since_ms: incident.opened_at_ms,
        });
    }
    out
}

/// The live card the investigation runs on: one that covers the
/// incident's key, or a new one doppel writes from the incident alone
/// (never from text a watch or anyone else wrote). `None` when the owner
/// turned a card about it down and none is live. Returns its id and
/// whether it was added.
pub fn ensure_card(
    ledger: &mut Ledger,
    incident: &Incident,
    now_ms: u64,
) -> Option<(String, bool)> {
    if let Some(card) = ledger
        .items
        .iter()
        .find(|i| i.status.is_live() && i.sources.iter().any(|s| s == &incident.key))
    {
        return Some((card.id.clone(), false));
    }
    if ledger.source_known(&incident.key) {
        return None;
    }
    let workflow = incident.workflow.label();
    let branch = incident.workflow.branch_label();
    let title = clip(
        &format!("Workflow {workflow} is failing on {branch}"),
        MAX_CARD_TITLE,
    );
    let item = DoppelItem {
        id: ledger.fresh_id(&title, now_ms),
        why: format!(
            "It failed on the default branch at commit {}. You asked doppel to investigate \
             such failures on its own.",
            incident.run.short_sha()
        ),
        kind: ItemKind::Risk,
        evidence: vec![
            format!("run {}", incident.run.run_id),
            format!("commit {}", incident.run.short_sha()),
        ],
        prompt: format!(
            "Find out why workflow {workflow} failed on {branch} at commit {} (run {}). \
             Read only: change nothing, and end with what should be done.",
            incident.run.head_sha, incident.run.run_id
        ),
        title,
        status: ItemStatus::Open,
        watch: Some(WATCH_CI.to_string()),
        sources: vec![incident.key.clone()],
        because: Some(format!(
            "you asked doppel to investigate failures of {workflow} on {branch} on its own"
        )),
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        ..DoppelItem::default()
    };
    let id = item.id.clone();
    ledger.items.push(item);
    Some((id, true))
}

/// What the failure's own job says once its investigation decided: the
/// run, the commit, the decision, and that nothing is fixed and nothing is
/// over until CI passes.
#[must_use]
pub fn investigated_evidence(incident: &Incident, verdict: &str, now_ms: u64) -> Evidence {
    Evidence {
        source: EvidenceSource::Research,
        revision: Some(incident.run.head_sha.clone()).filter(|s| !s.is_empty()),
        at_ms: now_ms,
        text: format!(
            "Investigated on its own as you asked: run {} at {}, {}. Nothing is fixed until you \
             start it; this stays open until CI passes again.",
            incident.run.run_id,
            incident.run.short_sha(),
            verdict_words(verdict)
        ),
        url: Some(incident.run.url.clone()).filter(|u| !u.is_empty()),
        claim: None,
    }
}
