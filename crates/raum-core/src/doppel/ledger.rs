//! Pure ledger transitions. No IO, no clock — callers pass `now_ms`.
//!
//! Three sources mutate a ledger:
//!
//! 1. **The observer** — [`Ledger::apply_ops`], heavily guarded: capped,
//!    de-duplicated against everything the user has already seen, and unable
//!    to touch items the user closed or cards made from outside text. A run
//!    that read outside text goes through [`Ledger::apply_outside_ops`],
//!    which can only add.
//! 2. **Session facts** — [`Ledger::note_prompt`] / [`Ledger::note_session_completed`].
//!    Deterministic self-checkmarking that needs no model.
//! 3. **The user** — dismiss / snooze / done / reopen.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use super::knowledge::{ProbeStatus, TargetOrigin, log_read_argv};
use super::model::{
    DismissReason, DoppelItem, DoppelOp, DoppelOps, Escalation, EscalationMode, Fact, FactState,
    FixPr, FixPrEvent, ItemKind, ItemStatus, JoinedCard, Ledger, MergedPr, Refusal, Reported,
    Response, Revert, RevertState, Rule, RunRecord,
};
use super::origin::Origin;
use super::secrets::redact_text;
use crate::agent::AgentKind;
use crate::provenance::PromptAuthor;

/// Open items older than this are retired: a gap nobody acted on for two
/// weeks is noise, not a reminder.
pub const ITEM_TTL_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// Closed items (done / dismissed / retired) kept as observer memory.
pub const MAX_CLOSED_ITEMS: usize = 40;
/// Run records are kept for this long — the daily caps count them, so
/// they must outlive the 24 h window they are counted over.
pub const RUN_HISTORY_MS: u64 = 48 * 60 * 60 * 1000;
/// Backstop on the number of run records, far above any daily cap.
pub const MAX_RUN_HISTORY: usize = 2000;
/// The observer may add at most this many items per run, whatever the cap.
pub const MAX_ADDS_PER_RUN: usize = 2;
/// Ops that change or close a card that exists: refused on a card made from
/// outside text ([`Ledger::apply_ops`]).
const TOUCHES_CARD: &[&str] = &["claim", "resolve", "retire", "reopen", "escalate", "snooze"];
/// The note on a card from outside text retired because its source ended.
pub const SOURCE_CLOSED: &str = "Its source is closed.";

pub(crate) const MAX_TITLE_CHARS: usize = 90;
pub(crate) const MAX_WHY_CHARS: usize = 320;
pub(crate) const MAX_PROMPT_CHARS: usize = 1500;
const MAX_NOTE_CHARS: usize = 240;
const MAX_EVIDENCE: usize = 4;
const MAX_EVIDENCE_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerLimits<'a> {
    /// Maximum live (open / claimed / landed / snoozed) items.
    pub max_open: usize,
    /// Whether a probe doppel proposes starts out allowed (the user set
    /// "observe" to "on its own") instead of waiting for a click.
    pub observe_auto: bool,
    /// The run read text written outside the project; what it adds is
    /// marked [`DoppelItem::outside_input`].
    pub outside_input: bool,
    /// The live sessions a `claim` op may name ("this session is already on
    /// it"). A claim for any other session — made up, or long finished —
    /// would hold the item for two days with nobody on it. Empty (the
    /// default): the run may not claim at all.
    pub live_sessions: &'a [String],
    /// Where a `probe` op that reads log lines goes: from a chat turn it
    /// becomes a log target proposal; from any other run it is refused.
    pub log_targets: LogTargetRoute,
}

/// Where a `probe` op that reads log lines ([`log_read_argv`]) goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LogTargetRoute {
    /// Refused: a background look never creates a target.
    #[default]
    Refuse,
    /// A chat turn: a log target proposal, waiting for the owner's click
    /// whatever `observe` says.
    Chat,
}

impl Default for LedgerLimits<'_> {
    fn default() -> Self {
        Self {
            max_open: 5,
            observe_auto: false,
            outside_input: false,
            live_sessions: &[],
            log_targets: LogTargetRoute::Refuse,
        }
    }
}

/// An open item the user has seen and left untouched this long is closed as
/// ignored — silence is an answer.
pub const IGNORE_AFTER_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// …and only after the inbox was opened on this many different days while
/// the item was open.
pub const SEEN_DAYS_TO_IGNORE: u32 = 3;
/// A claimed or landed item nothing has happened to for this long goes back
/// to open.
pub const STUCK_AFTER_MS: u64 = 48 * 60 * 60 * 1000;
/// Lines of permanent memory kept per project.
pub const MAX_MEMORY: usize = 1000;
/// Unanswered or rejected reports in one category, with none acted on,
/// before doppel stops raising that category on its own.
pub const LEARN_REJECTED: usize = 3;
/// With some acted on: this many rejected, outnumbering acted 4 to 1.
pub const LEARN_REJECTED_MIXED: usize = 6;
/// Only responses this recent count towards what doppel concludes.
pub const LEARN_WINDOW_MS: u64 = 60 * 24 * 60 * 60 * 1000;
/// A watch doppel switched off by itself is tried again after this long:
/// interests change, and a mute nobody chose must not be forever.
pub const LEARNED_MUTE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Risks a full ledger of risks may still take on top of its cap.
pub const MAX_RISK_OVERFLOW: usize = 5;
pub const MAX_RULES: usize = 30;
/// A reflection or ideas run that failed (or never finished) is tried again
/// after this, not after the days a successful one waits.
pub const RETRY_MS: u64 = 6 * 60 * 60 * 1000;
pub(crate) const MAX_RULE_CHARS: usize = 240;
/// Research report kept on an item.
pub const MAX_RESEARCH_CHARS: usize = 8000;
/// Pull requests doppel merged on its own that the ledger remembers.
pub const MAX_MERGED_KEPT: usize = 50;

/// What one observer run did to the ledger.
/// A card the developer asked for in the chat ([`Ledger::add_requested`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestedTask<'a> {
    pub title: &'a str,
    pub why: &'a str,
    pub prompt: &'a str,
    /// Their message.
    pub message_seq: u64,
}

/// The most cards that join one card ([`Ledger::join_cards`]): a fix stays
/// one change a reviewer can follow.
pub const MAX_JOINED_CARDS: usize = 4;

/// Why [`Ledger::add_requested`] added nothing: a live card has that title.
pub const ALREADY_ON_THE_LIST: &str = "it is already on the list";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApplyReport {
    pub added: u32,
    pub claimed: u32,
    pub resolved: u32,
    pub reopened: u32,
    pub retired: u32,
    /// Standing instructions added or removed.
    pub rules: u32,
    /// Facts learned or forgotten, probes proposed.
    pub knowledge: u32,
    /// Cards that joined another, one change settling them all.
    pub joined: u32,
    /// Ops dropped by a guard (cap, duplicate, unknown id, …).
    pub rejected: u32,
    /// Ids of the items added by this run, in order.
    pub added_ids: Vec<String>,
    /// Items the triage model wants a stronger agent on.
    pub escalations: Vec<Escalation>,
    /// What became of each op, in the order of the ops.
    pub outcomes: Vec<OpOutcome>,
}

/// What became of one op: the id it applied to, or why code refused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpOutcome {
    /// Its position among the run's ops.
    pub index: usize,
    /// The op, trimmed and lowercase.
    pub op: String,
    pub result: Result<String, Refusal>,
}

impl ApplyReport {
    pub fn changed(&self) -> bool {
        self.added
            + self.claimed
            + self.resolved
            + self.reopened
            + self.retired
            + self.rules
            + self.knowledge
            + self.joined
            > 0
    }
}

impl Ledger {
    pub fn live_count(&self) -> usize {
        self.items.iter().filter(|i| i.status.is_live()).count()
    }

    pub fn item_mut(&mut self, id: &str) -> Option<&mut DoppelItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    /// Fold the open cards `with` into open card `host`: they are one
    /// problem, so one investigation, one fix, one branch and one pull
    /// request settle them all, as a developer would bundle them. A card joins only where a fix doppel
    /// starts on `host` could carry it without asking anything new: open,
    /// from the project (never from outside text, an issue or a web-informed
    /// report), in the same worktree, with no fix, investigation or pull
    /// request of its own going, and not one the developer said no or not
    /// now to fixing. At most [`MAX_JOINED_CARDS`] join one card. Each that
    /// joins closes as joined, its evidence, sources and task carried over.
    /// Returns the ids that joined.
    pub fn join_cards(&mut self, host: &str, with: &[String], now_ms: u64) -> Vec<String> {
        let Some(h) = self.items.iter().find(|i| i.id == host) else {
            return Vec::new();
        };
        if h.status != ItemStatus::Open || super::authority::item_is_outside(h) {
            return Vec::new();
        }
        let (worktree, title, stage) = (h.worktree.clone(), h.title.clone(), h.work_stage());
        let room = MAX_JOINED_CARDS.saturating_sub(h.joined.len());
        let mut ids: Vec<String> = Vec::new();
        for id in with.iter().map(|id| id.trim()) {
            if ids.len() == room || id == host || ids.iter().any(|j| j == id) {
                continue;
            }
            let joins = self.items.iter().find(|i| i.id == id).is_some_and(|c| {
                c.status == ItemStatus::Open
                    && !super::authority::item_is_outside(c)
                    && c.watch.as_deref() != Some(super::WATCH_ISSUES)
                    && !c.research_is_outside()
                    && c.worktree == worktree
                    // The setup's level for the host's stage is what the fix
                    // may do: a card of another stage would ride on it.
                    && c.work_stage() == stage
                    && !c.research_running
                    && !c.fix_declined
                    && !c.fix_not_now
                    && c.pr.as_ref().is_none_or(|pr| pr.state != "open")
            });
            if joins {
                ids.push(id.to_string());
            }
        }
        let mut carried: Vec<DoppelItem> = Vec::new();
        for item in &mut self.items {
            if !ids.contains(&item.id) {
                continue;
            }
            carried.push(item.clone());
            item.status = ItemStatus::Retired;
            item.joined_into = Some(host.to_string());
            item.note = Some(redact_text(&format!(
                "Joined “{title}”: one change settles both."
            )));
            item.updated_at_ms = now_ms;
            item.closed_at_ms = now_ms;
            item.joined.clear();
        }
        let Some(h) = self.item_mut(host) else {
            return Vec::new();
        };
        for c in carried {
            for e in c.evidence {
                if !h.evidence.contains(&e) {
                    h.evidence.push(e);
                }
            }
            for s in c.sources {
                if !h.sources.contains(&s) {
                    h.sources.push(s);
                }
            }
            h.joined.push(JoinedCard {
                id: c.id,
                title: c.title,
                why: c.why,
                prompt: c.prompt,
            });
            h.joined.extend(c.joined);
        }
        if !ids.is_empty() {
            h.updated_at_ms = now_ms;
        }
        ids
    }

    /// Apply the observer's ops. Unknown or disallowed ops are counted as
    /// rejected and otherwise ignored — a cheap model's mistakes must never
    /// corrupt the ledger or resurrect something the user closed. No op of
    /// any run changes or closes a card made from outside text (plan 70
    /// §3.2): it closes by code, by age, when its fix merges, or by the
    /// developer.
    pub fn apply_ops(&mut self, ops: &DoppelOps, limits: LedgerLimits, now_ms: u64) -> ApplyReport {
        let mut report = ApplyReport::default();
        for (index, op) in ops.ops.iter().enumerate() {
            let kind = op.op.trim().to_ascii_lowercase();
            let target = || {
                op.id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string)
                    .ok_or(Refusal::Invalid)
            };
            let on_outside_card = TOUCHES_CARD.contains(&kind.as_str())
                && target().is_ok_and(|id| {
                    self.items
                        .iter()
                        .any(|i| i.id == id && super::authority::item_is_outside(i))
                });
            let result: Result<String, Refusal> = match kind.as_str() {
                _ if on_outside_card => Err(Refusal::OutsideText),
                "add" => {
                    let id = if (report.added as usize) < MAX_ADDS_PER_RUN {
                        self.apply_add(op, limits, now_ms)
                    } else {
                        Err(Refusal::Full)
                    };
                    if let Ok(id) = &id {
                        report.added += 1;
                        report.added_ids.push(id.clone());
                        if let Some(mode) = op.mode.as_deref().and_then(EscalationMode::parse) {
                            report.escalations.push(Escalation {
                                item_id: id.clone(),
                                mode,
                            });
                        }
                    }
                    id
                }
                "escalate" => {
                    let mode = op
                        .mode
                        .as_deref()
                        .and_then(EscalationMode::parse)
                        .ok_or(Refusal::Invalid);
                    let id = target().and_then(|id| match self.items.iter().find(|i| i.id == id) {
                        Some(i) if i.status == ItemStatus::Open => Ok(id),
                        Some(_) => Err(Refusal::WrongState),
                        None => Err(Refusal::NotFound),
                    });
                    match (id, mode) {
                        (Ok(id), Ok(mode)) => {
                            // The cards that are the same problem join it:
                            // one investigation, one fix, one pull request.
                            let with = op.with.as_deref().unwrap_or_default();
                            report.joined += self.join_cards(&id, with, now_ms).len() as u32;
                            report.escalations.push(Escalation {
                                item_id: id.clone(),
                                mode,
                            });
                            Ok(id)
                        }
                        (Err(e), _) | (_, Err(e)) => Err(e),
                    }
                }
                // The project model is written by a study alone
                // (`understanding::study::apply_study_ops`).
                "entry" | "absent" | "unknown" => Err(Refusal::NotHere),
                // How the project works lives in the project model, which
                // only a study writes: no look, chat turn or scout adds a
                // fact about it.
                "know"
                    if super::knowledge::is_model_topic(op.kind.as_deref().unwrap_or_default()) =>
                {
                    Err(Refusal::NotHere)
                }
                "know" => {
                    let note = op.note.as_deref().unwrap_or_default();
                    let id = self.fresh_id(note, now_ms);
                    // What a run that read outside text learns is marked so:
                    // it never sets the project's tempo.
                    let learned = self.knowledge.learn(
                        id,
                        op.kind.as_deref().unwrap_or_default(),
                        note,
                        Origin::of_run(limits.outside_input),
                        now_ms,
                    );
                    report.knowledge += u32::from(learned.is_some());
                    learned.ok_or(if note.trim().is_empty() {
                        Refusal::Invalid
                    } else {
                        Refusal::Duplicate
                    })
                }
                // Only a reflection writes lessons, through
                // `learning::apply_learning_ops`, which checks what each
                // cites against what that run was shown.
                "lesson" | "unlesson" => Err(Refusal::NotHere),
                // Facts only, and never the developer's: a probe, or a fact
                // they added, goes only when they remove it.
                "forget" => {
                    let by = Origin::of_run(limits.outside_input);
                    let forgotten =
                        target().and_then(|id| self.knowledge.forget_fact(&id, by).map(|()| id));
                    report.knowledge += u32::from(forgotten.is_ok());
                    forgotten
                }
                // Before the first overview no run proposes a check; after
                // it a proposal waits for the next check question.
                "probe" if !self.understanding.ready() => Err(Refusal::NotHere),
                // A log read is never a probe: from a chat turn it is a
                // log target proposal, from anything else it is refused.
                "probe" if log_read_argv(op.prompt.as_deref().unwrap_or_default()).is_some() => {
                    let argv =
                        log_read_argv(op.prompt.as_deref().unwrap_or_default()).unwrap_or_default();
                    match limits.log_targets {
                        LogTargetRoute::Chat => {
                            let proposed = self.knowledge.propose_log_target(
                                &argv,
                                TargetOrigin::Chat,
                                now_ms,
                            );
                            report.knowledge += u32::from(proposed.is_ok());
                            proposed.map_err(|_| Refusal::Invalid)
                        }
                        LogTargetRoute::Refuse => Err(Refusal::NotHere),
                    }
                }
                "probe" => {
                    let command = op.prompt.as_deref().unwrap_or_default();
                    let id = self.fresh_id(command, now_ms);
                    let status = if limits.observe_auto {
                        ProbeStatus::Allowed
                    } else {
                        ProbeStatus::Proposed
                    };
                    let proposed = self.knowledge.propose_probe(
                        id,
                        command,
                        op.note.as_deref().unwrap_or_default(),
                        status,
                        now_ms,
                    );
                    report.knowledge += u32::from(proposed.is_some());
                    proposed.ok_or(Refusal::Invalid)
                }
                // Standing instructions are the developer's: only code
                // applying what their message said (`effects::apply`)
                // changes them, never a run's ops.
                "rule" | "unrule" => Err(Refusal::NotHere),
                "claim" => {
                    let claimed = self.apply_claim(op, limits.live_sessions, now_ms);
                    report.claimed += u32::from(claimed.is_ok());
                    claimed
                }
                "resolve" => {
                    let closed = self.apply_close(op, ItemStatus::Done, now_ms);
                    report.resolved += u32::from(closed.is_ok());
                    closed
                }
                "retire" => {
                    let closed = self.apply_close(op, ItemStatus::Retired, now_ms);
                    report.retired += u32::from(closed.is_ok());
                    closed
                }
                "reopen" => {
                    let reopened = self.apply_reopen(op, now_ms);
                    report.reopened += u32::from(reopened.is_ok());
                    reopened
                }
                _ => Err(Refusal::Invalid),
            };
            if result.is_err() {
                report.rejected += 1;
            }
            report.outcomes.push(OpOutcome {
                index,
                op: kind,
                result,
            });
        }
        // A later add may have evicted an item escalated earlier in the run.
        report.escalations.retain(|e| {
            self.items
                .iter()
                .any(|i| i.id == e.item_id && i.status == ItemStatus::Open)
        });
        self.prune();
        report
    }

    /// The only way a run that read outside text changes the ledger (plan 70
    /// §3.2): it adds at most [`MAX_ADDS_PER_RUN`] cards, each tied to
    /// sources that run was `shown`, marked [`DoppelItem::outside_input`],
    /// with its `mode` kept as a recommendation that starts nothing. A card
    /// whose source is already on the ledger or was turned down is dropped,
    /// never merged into the one there. Every other op is refused and
    /// counted; nothing that exists changes.
    pub fn apply_outside_ops(
        &mut self,
        ops: &DoppelOps,
        shown: &BTreeSet<String>,
        limits: LedgerLimits,
        now_ms: u64,
    ) -> ApplyReport {
        let limits = LedgerLimits {
            outside_input: true,
            live_sessions: &[],
            ..limits
        };
        let mut report = ApplyReport::default();
        for (index, op) in ops.ops.iter().enumerate() {
            let kind = op.op.trim().to_ascii_lowercase();
            let result = if kind != "add" {
                Err(Refusal::NotHere)
            } else if report.added as usize >= MAX_ADDS_PER_RUN {
                Err(Refusal::Full)
            } else {
                self.apply_outside_add(op, shown, limits, now_ms)
            };
            match &result {
                Ok(id) => {
                    report.added += 1;
                    report.added_ids.push(id.clone());
                }
                Err(_) => report.rejected += 1,
            }
            report.outcomes.push(OpOutcome {
                index,
                op: kind,
                result,
            });
        }
        self.prune();
        report
    }

    /// One `add` of an outside run: its sources checked against what it was
    /// shown, its watch taken from the first of them (not from the model),
    /// its mode only a recommendation.
    fn apply_outside_add(
        &mut self,
        op: &DoppelOp,
        shown: &BTreeSet<String>,
        limits: LedgerLimits,
        now_ms: u64,
    ) -> Result<String, Refusal> {
        let sources: Vec<String> = op
            .sources
            .iter()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let Some(first) = sources.first() else {
            return Err(Refusal::Invalid);
        };
        if sources.iter().any(|s| !shown.contains(s)) {
            return Err(Refusal::NotFound);
        }
        let watch = match first.split_once(':') {
            Some(("session", _)) => Some(super::WATCH_SESSIONS.to_string()),
            Some(("journal", _)) | None => non_empty(op.watch.as_deref()),
            Some((watch, _)) => Some(watch.to_string()),
        };
        let recommended = op.mode.as_deref().and_then(EscalationMode::parse);
        let add = DoppelOp {
            watch,
            sources: Some(sources),
            mode: None,
            ..op.clone()
        };
        let id = self.apply_add(&add, limits, now_ms)?;
        if let Some(item) = self.item_mut(&id) {
            item.recommended = recommended;
        }
        Ok(id)
    }

    /// Cards from outside text whose every source the beat saw end (the
    /// issue was closed, the pull request merged): retired, "Its source is
    /// closed." A card a session is working on stays with that session.
    /// Returns the ids retired.
    pub fn close_outside_cleared(&mut self, cleared: &[String], now_ms: u64) -> Vec<String> {
        let mut closed = Vec::new();
        for item in &mut self.items {
            let ended = matches!(
                item.status,
                ItemStatus::Open | ItemStatus::Snoozed | ItemStatus::Landed
            ) && super::authority::item_is_outside(item)
                && !item.sources.is_empty()
                && item.sources.iter().all(|s| cleared.contains(s));
            if ended {
                item.status = ItemStatus::Retired;
                item.note = Some(SOURCE_CLOSED.to_string());
                item.updated_at_ms = now_ms;
                closed.push(item.id.clone());
            }
        }
        closed
    }

    /// Returns the new item's id, or why it was not added.
    fn apply_add(
        &mut self,
        op: &DoppelOp,
        limits: LedgerLimits,
        now_ms: u64,
    ) -> Result<String, Refusal> {
        // Redacted before clipped: a look reads the repository (Codex's
        // shell can open `.env`) and may quote what it read, and all of this
        // is stored and goes into later prompts and fix briefs.
        let title = clip(
            &redact_text(op.title.as_deref().unwrap_or_default()),
            MAX_TITLE_CHARS,
        );
        let why = clip(
            &redact_text(op.why.as_deref().unwrap_or_default()),
            MAX_WHY_CHARS,
        );
        let evidence: Vec<String> = op
            .evidence
            .iter()
            .flatten()
            .map(|e| clip(&redact_text(e), MAX_EVIDENCE_CHARS))
            .filter(|e| !e.is_empty())
            .take(MAX_EVIDENCE)
            .collect();
        if title.is_empty() {
            return Err(Refusal::Invalid);
        }
        // An item without a pointer is an opinion; the whole point of the
        // ledger is that every row can be checked.
        if why.is_empty() || evidence.is_empty() {
            return Err(Refusal::NoEvidence);
        }
        let sources: Vec<String> = op
            .sources
            .iter()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            // An ideas report is one text holding several ideas: they are
            // told apart by their wording, never by the report they share.
            .filter(|s| s.split(':').next() != Some(super::WATCH_IDEAS))
            .take(8)
            .collect();
        let key = title_key(&title);
        // The same title is already on the ledger.
        if self
            .items
            .iter()
            .any(|i| i.status.is_live() && title_key(&i.title) == key)
        {
            return Err(Refusal::Duplicate);
        }
        if sources.is_empty() {
            // Nothing identifies what this is about but its wording, so a
            // title the user turned down stays turned down.
            let turned_down = self
                .memory
                .iter()
                .any(|m| m.response.blocks_repeat() && title_key(&m.title) == key)
                || self
                    .items
                    .iter()
                    .any(|i| i.response().blocks_repeat() && title_key(&i.title) == key);
            if turned_down {
                return Err(Refusal::TurnedDown);
            }
        } else {
            // A watch report is identified by its source, not its wording:
            // it is a duplicate while that occurrence is on the ledger, and
            // unwanted while the occurrence the user turned down is still
            // going on. Once the occurrence ends ([`Self::end_occurrence`])
            // the same source may be raised again — a deploy that fails
            // again next month is news.
            let live = |source: &String| {
                self.items
                    .iter()
                    .any(|i| i.status.is_live() && i.sources.contains(source))
            };
            let turned_down = |source: &String| {
                self.memory
                    .iter()
                    .any(|m| m.response.blocks_repeat() && m.sources.contains(source))
                    || self
                        .items
                        .iter()
                        .any(|i| i.response().blocks_repeat() && i.sources.contains(source))
            };
            if sources.iter().any(live) {
                return Err(Refusal::Duplicate);
            }
            if sources.iter().any(turned_down) {
                return Err(Refusal::TurnedDown);
            }
        }
        let watch = non_empty(op.watch.as_deref());
        let kind = ItemKind::parse(op.kind.as_deref().unwrap_or_default());
        // Muted by what the item *is*, not only by the label it came with:
        // a next step read off a session is an idea, and "no more ideas"
        // has to cover it.
        let category = match watch.as_deref() {
            Some(w) => w,
            None if kind == ItemKind::Next => super::WATCH_IDEAS,
            None => super::WATCH_SESSIONS,
        };
        // Nothing is raised in a muted category. What the developer asks for
        // in the chat is a requested card (`add_requested`), which no mute
        // matches.
        if self.is_muted(category) {
            return Err(Refusal::SwitchedOff);
        }
        // Capacity last, so nothing is evicted for an add that is then
        // refused. A full ledger must never swallow a risk: it takes the
        // place of the oldest open item that is not one (a next step
        // before a gap before a loose end), and when every slot is a risk
        // it goes on top — bounded, so a runaway look cannot flood it.
        if self.live_count() >= limits.max_open {
            if kind != ItemKind::Risk {
                return Err(Refusal::Full);
            }
            let rank = |k: ItemKind| match k {
                ItemKind::Next => 0,
                ItemKind::Gap => 1,
                _ => 2,
            };
            let evict = self
                .items
                .iter()
                .enumerate()
                .filter(|(_, i)| i.status == ItemStatus::Open && i.kind != ItemKind::Risk)
                .min_by_key(|(_, i)| (rank(i.kind), i.created_at_ms))
                .map(|(at, _)| at);
            match evict {
                Some(at) => {
                    self.items[at].status = ItemStatus::Retired;
                    self.items[at].note = Some("Made room for something more urgent.".to_string());
                    self.items[at].updated_at_ms = now_ms;
                }
                None if self.live_count() >= limits.max_open + MAX_RISK_OVERFLOW => {
                    return Err(Refusal::Full);
                }
                None => {}
            }
        }
        let prompt = clip(
            &redact_text(op.prompt.as_deref().unwrap_or_default()),
            MAX_PROMPT_CHARS,
        );
        let item = DoppelItem {
            id: self.fresh_id(&title, now_ms),
            prompt: if prompt.is_empty() {
                title.clone()
            } else {
                prompt
            },
            title,
            why,
            kind,
            evidence,
            worktree: non_empty(op.worktree.as_deref()),
            watch,
            sources,
            status: ItemStatus::Open,
            outside_input: limits.outside_input,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            ..DoppelItem::default()
        };
        let id = item.id.clone();
        self.items.push(item);
        Ok(id)
    }

    /// Add a standing instruction the developer gave in the chat. `watch`,
    /// when it names a source (a built-in watch, a custom watch or a
    /// routine), switches it off. Returns the rule id; `None` for empty
    /// text, a duplicate, or a full rule list. Credentials in the text are
    /// redacted before it is stored.
    pub fn add_rule(&mut self, text: &str, watch: Option<&str>, now_ms: u64) -> Option<String> {
        self.try_add_rule(text, watch, now_ms).ok()
    }

    /// [`Self::add_rule`], saying why nothing was added.
    pub fn try_add_rule(
        &mut self,
        text: &str,
        watch: Option<&str>,
        now_ms: u64,
    ) -> Result<String, Refusal> {
        let text = clip(&redact_text(text), MAX_RULE_CHARS);
        let key = title_key(&text);
        if text.is_empty() {
            return Err(Refusal::Invalid);
        }
        if self.rules.iter().any(|r| title_key(&r.text) == key) {
            return Err(Refusal::Duplicate);
        }
        if self.rules.len() >= MAX_RULES {
            return Err(Refusal::Full);
        }
        let id = self.fresh_id(&text, now_ms);
        self.rules.push(Rule {
            id: id.clone(),
            text,
            watch: non_empty(watch).filter(|w| super::sources::is_source_id(w)),
            created_at_ms: now_ms,
            learned: false,
            origin: Origin::DeveloperTyped,
        });
        Ok(id)
    }

    /// Items whose fix may have a pull request worth looking up: started
    /// from doppel, and not yet seen merged or closed.
    pub fn awaits_fix_pr(&self) -> bool {
        self.items.iter().any(|i| {
            i.dispatched
                && i.pr.as_ref().is_none_or(|pr| pr.state == "open")
                && (i.status.is_live() || i.status == ItemStatus::Done)
        })
    }

    /// Take note of the pull requests on doppel's fix branches
    /// (`doppel/<slug>-<item id>`). A merged one closes its item — that,
    /// not a look's opinion, is what "done" means for a fix. Returns what
    /// changed, per item, so the user can be told.
    pub fn note_fix_prs(
        &mut self,
        prs: &[(String, FixPr)],
        now_ms: u64,
    ) -> Vec<(String, FixPrEvent)> {
        let mut events = Vec::new();
        for (branch, pr) in prs {
            // The branch the fix was started on, exactly; else (fixes
            // started before that was recorded) `doppel/…-<id>`.
            let Some(item) = self.items.iter_mut().find(|i| {
                i.dispatched
                    && i.fix_branch.as_ref().map_or_else(
                        || {
                            branch.strip_prefix("doppel/").is_some_and(|rest| {
                                rest == i.id || rest.ends_with(&format!("-{}", i.id))
                            })
                        },
                        |recorded| recorded == branch,
                    )
            }) else {
                continue;
            };
            let before = item.pr.clone();
            if before.as_ref() == Some(pr) {
                continue;
            }
            let event = match (before.as_ref(), pr.state.as_str()) {
                (Some(old), "merged") if old.state != "merged" => Some(FixPrEvent::Merged),
                (None, "merged") => Some(FixPrEvent::Merged),
                (Some(old), "closed") if old.state != "closed" => Some(FixPrEvent::Closed),
                (None, "closed") => Some(FixPrEvent::Closed),
                (None, _) => Some(FixPrEvent::Opened),
                (Some(old), _) if old.checks != "red" && pr.checks == "red" => {
                    Some(FixPrEvent::ChecksFailed)
                }
                (Some(old), _) if old.checks != "green" && pr.checks == "green" => {
                    Some(FixPrEvent::ChecksPassed)
                }
                _ => None,
            };
            item.pr = Some(pr.clone());
            item.updated_at_ms = now_ms;
            match event {
                Some(FixPrEvent::Merged) => {
                    item.status = ItemStatus::Done;
                    item.note = Some(format!("Pull request #{} was merged.", pr.number));
                }
                Some(FixPrEvent::Closed) if item.status.is_live() => {
                    // Not merged: the work is not done, and nobody is on it.
                    reopen(item);
                    item.claimed_by = None;
                    item.claimed_by_look = false;
                    item.note = Some(format!(
                        "Pull request #{} was closed without merging.",
                        pr.number
                    ));
                }
                _ => {}
            }
            if let Some(event) = event {
                events.push((item.id.clone(), event));
            }
        }
        events
    }

    /// Record when items closed: a live item has no closing time, a closed
    /// one keeps the first it was given. Every closing path stamps
    /// `updated_at_ms`, so that is the time — also for items closed before
    /// this was recorded. Returns whether anything changed.
    pub fn stamp_closures(&mut self) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            let stamp = if item.status.is_live() {
                0
            } else if item.closed_at_ms == 0 {
                item.updated_at_ms
            } else {
                continue;
            };
            changed |= item.closed_at_ms != stamp;
            item.closed_at_ms = stamp;
        }
        changed
    }

    /// doppel merged a pull request on its own.
    pub fn note_merged(&mut self, number: u64, url: &str, title: &str, now_ms: u64) -> bool {
        self.note_merge(number, url, title, now_ms, false)
    }

    /// The same for the pull request of doppel's own fix.
    pub fn note_merged_fix(&mut self, number: u64, url: &str, title: &str, now_ms: u64) -> bool {
        self.note_merge(number, url, title, now_ms, true)
    }

    /// How many of its own fixes doppel merged since `since_ms`.
    #[must_use]
    pub fn fixes_merged_since(&self, since_ms: u64) -> usize {
        self.merged
            .iter()
            .filter(|m| m.fix && m.at_ms >= since_ms)
            .count()
    }

    /// How many Dependabot updates doppel merged since `since_ms`.
    #[must_use]
    pub fn updates_merged_since(&self, since_ms: u64) -> usize {
        self.merged
            .iter()
            .filter(|m| !m.fix && m.at_ms >= since_ms)
            .count()
    }

    /// Mark the merges of `numbers` (not yet on a line) as told by line
    /// `seq`, where their Undo is.
    pub fn note_merge_line(&mut self, numbers: &[u64], seq: u64) -> bool {
        let mut changed = false;
        for m in &mut self.merged {
            if m.line_seq.is_none() && numbers.contains(&m.number) {
                m.line_seq = Some(seq);
                changed = true;
            }
        }
        changed
    }

    /// The merges line `seq` told that are not reverted yet: what its Undo
    /// reverts.
    #[must_use]
    pub fn undoable_on_line(&self, seq: u64) -> Vec<&MergedPr> {
        self.merged
            .iter()
            .filter(|m| m.line_seq == Some(seq) && m.reverted.is_none())
            .collect()
    }

    /// Record that merge `number` (`url`) was reverted. `false` when it is
    /// not one doppel made or was already reverted.
    pub fn note_reverted(&mut self, number: u64, url: &str, revert: Revert) -> bool {
        let Some(m) = self
            .merged
            .iter_mut()
            .find(|m| m.number == number && m.url == url && m.reverted.is_none())
        else {
            return false;
        };
        m.reverted = Some(revert);
        true
    }

    /// Set where the revert pull request of merge `number` (`url`) stands.
    pub fn note_revert_state(&mut self, number: u64, url: &str, state: RevertState) -> bool {
        let Some(pr) = self
            .merged
            .iter_mut()
            .find(|m| m.number == number && m.url == url)
            .and_then(|m| m.reverted.as_mut())
            .and_then(|r| r.pr.as_mut())
        else {
            return false;
        };
        let changed = pr.state != state;
        pr.state = state;
        changed
    }

    fn note_merge(&mut self, number: u64, url: &str, title: &str, now_ms: u64, fix: bool) -> bool {
        if self
            .merged
            .iter()
            .any(|m| m.number == number && m.url == url)
        {
            return false;
        }
        self.merged.push(MergedPr {
            number,
            url: url.to_string(),
            title: title.to_string(),
            at_ms: now_ms,
            fix,
            ..MergedPr::default()
        });
        let excess = self.merged.len().saturating_sub(MAX_MERGED_KEPT);
        self.merged.drain(..excess);
        true
    }

    /// Drop a lesson — the reflection run's, or the user's from the inbox.
    pub fn forget_lesson(&mut self, id: &str) -> bool {
        let before = self.lessons.len();
        self.lessons.retain(|l| l.id != id);
        self.lessons.len() != before
    }

    /// A reflection run ended. Only a successful one counts as having
    /// thought things over; a failed one is retried in [`RETRY_MS`].
    pub fn finish_reflection(&mut self, ok: bool, now_ms: u64) {
        if ok {
            self.last_reflect_ms = now_ms;
            self.reflect_retry_at_ms = 0;
        } else {
            self.reflect_retry_at_ms = now_ms + RETRY_MS;
        }
    }

    /// Remove a standing instruction. Removing one doppel learned by itself
    /// also wipes the slate for that category: only what happens from now on
    /// counts, so it does not immediately re-learn the same thing.
    pub fn remove_rule(&mut self, id: &str, now_ms: u64) -> bool {
        self.try_remove_rule(id, now_ms).is_ok()
    }

    /// [`Self::remove_rule`]; `NotFound` when there is no such rule.
    ///
    /// The one way a rule goes: unrule, expiry and [`Self::unlearn`]. When
    /// a learned mute ends, what its watch still reports is forgotten too,
    /// so the next heartbeat journals it afresh and a look judges it. The
    /// occurrences are not ended: what the developer turned down stays
    /// turned down.
    pub fn try_remove_rule(&mut self, id: &str, now_ms: u64) -> Result<(), Refusal> {
        let Some(at) = self.rules.iter().position(|r| r.id == id) else {
            return Err(Refusal::NotFound);
        };
        let rule = self.rules.remove(at);
        if let (true, Some(watch)) = (rule.learned, rule.watch) {
            let prefix = format!("{watch}:");
            self.facts.retain(|key, _| !key.starts_with(&prefix));
            self.learn_since.insert(watch, now_ms);
        }
        Ok(())
    }

    /// End every mute doppel taught itself in a category the developer has
    /// acted on since: they want those reports after all. Returns the rules
    /// it dropped, so the caller can say so.
    pub fn unlearn(&mut self, now_ms: u64) -> Vec<Rule> {
        let wanted: Vec<Rule> = self
            .rules
            .iter()
            .filter(|r| {
                r.learned
                    && r.watch.as_deref().is_some_and(|watch| {
                        self.memory.iter().any(|m| {
                            m.category == watch
                                && m.response == Response::Acted
                                && m.at_ms > r.created_at_ms
                        })
                    })
            })
            .cloned()
            .collect();
        for rule in &wanted {
            self.remove_rule(&rule.id, now_ms);
        }
        wanted
    }

    /// Bring the permanent memory up to date with the items, then stop
    /// raising any category whose reports keep going unanswered. Returns the
    /// instructions doppel just wrote for itself, so the caller can tell the
    /// user — learning is never silent.
    pub fn learn(&mut self, now_ms: u64) -> Vec<Rule> {
        for item in &self.items {
            let response = item.response();
            match self.memory.iter_mut().find(|m| m.id == item.id) {
                Some(entry) => {
                    if entry.response != response {
                        entry.response = response;
                        entry.at_ms = item.updated_at_ms;
                    }
                    entry.title.clone_from(&item.title);
                    entry.outside = Some(item.outside_input);
                }
                None => self.memory.push(Reported {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    category: item.category().to_string(),
                    sources: item.sources.clone(),
                    response,
                    at_ms: item.updated_at_ms,
                    outside: Some(item.outside_input),
                }),
            }
        }
        if self.memory.len() > MAX_MEMORY {
            let drop = self.memory.len() - MAX_MEMORY;
            self.memory.drain(..drop);
        }

        let mut learned = Vec::new();
        // Built-ins and the custom watches and routines it has reported from.
        let categories =
            super::sources::categories(self.memory.iter().map(|m| m.category.as_str()));
        for category in &categories {
            let category = category.as_str();
            if self.is_muted(category)
                || self.rules.len() >= MAX_RULES
                || super::NEVER_AUTO_MUTED.contains(&category)
            {
                continue;
            }
            let (acted, rejected) = self.responses(category, now_ms);
            let lost_interest = (acted == 0 && rejected >= LEARN_REJECTED)
                || (rejected >= LEARN_REJECTED_MIXED && rejected >= acted * 4);
            if !lost_interest {
                continue;
            }
            let rule = Rule {
                id: self.fresh_id(category, now_ms),
                text: format!(
                    "Stopped raising {}: the last {rejected} went unanswered or were dismissed.",
                    super::sources::source_label(category)
                ),
                watch: Some(category.to_string()),
                created_at_ms: now_ms,
                learned: true,
                origin: Origin::ObservedByCode,
            };
            self.rules.push(rule.clone());
            learned.push(rule);
        }
        learned
    }

    /// `(acted on, rejected)` for one category, counting only what happened
    /// since the user last reset it.
    pub fn responses(&self, category: &str, now_ms: u64) -> (usize, usize) {
        // What the user thought of this two months ago says little about
        // today, and "the last N" has to mean recent ones.
        let since = self
            .learn_since
            .get(category)
            .copied()
            .unwrap_or(0)
            .max(now_ms.saturating_sub(LEARN_WINDOW_MS));
        let count = |response| {
            self.memory
                .iter()
                .filter(|m| m.category == category && m.at_ms >= since && m.response == response)
                .count()
        };
        (count(Response::Acted), count(Response::Rejected))
    }

    /// A standing instruction switched this watch off, the developer's or
    /// one doppel learned: nothing is raised from it, and nothing paid
    /// (ideas, scouts) runs for it.
    pub fn is_muted(&self, watch: &str) -> bool {
        self.rules.iter().any(|r| r.watch.as_deref() == Some(watch))
    }

    /// The developer switched this watch off: it is not even collected. A
    /// mute doppel learned is not this (see [`Self::is_muted`]).
    pub fn switched_off(&self, watch: &str) -> bool {
        self.rules
            .iter()
            .any(|r| !r.learned && r.watch.as_deref() == Some(watch))
    }

    /// Fold one heartbeat's facts into the ledger. `collected` names the
    /// watches that actually ran (a watch that could not run must not make
    /// its facts look "cleared"). Returns the facts that are new or changed,
    /// and the keys that disappeared.
    pub fn reconcile_facts(
        &mut self,
        collected: &[&str],
        facts: &[Fact],
        now_ms: u64,
    ) -> (Vec<Fact>, Vec<String>) {
        let mut fresh = Vec::new();
        for fact in facts {
            let digest = digest_of(&[&fact.summary, &fact.detail]);
            // The source's date when it gave one, else when doppel saw it.
            let since = |first_seen_ms: u64| match fact.since_ms {
                0 => first_seen_ms,
                source => source,
            };
            match self.facts.get_mut(&fact.key) {
                Some(state) => {
                    // A fact stored before dates were kept learns its date.
                    if state.since_ms == 0 {
                        state.since_ms = since(state.first_seen_ms);
                    }
                    if state.digest != digest {
                        state.digest = digest;
                        state.summary.clone_from(&fact.summary);
                        fresh.push(fact.clone());
                    }
                }
                None => {
                    self.facts.insert(
                        fact.key.clone(),
                        FactState {
                            digest,
                            first_seen_ms: now_ms,
                            since_ms: since(now_ms),
                            summary: fact.summary.clone(),
                        },
                    );
                    fresh.push(fact.clone());
                }
            }
        }
        let cleared: Vec<String> = self
            .facts
            .keys()
            .filter(|key| {
                let watch = key.split(':').next().unwrap_or_default();
                collected.contains(&watch) && !facts.iter().any(|f| &f.key == *key)
            })
            .cloned()
            .collect();
        for key in &cleared {
            self.facts.remove(key);
            self.end_occurrence(key);
        }
        // An aggregate (`issues:open`, `dependabot_prs:open`) never clears;
        // a change in it is the new occurrence.
        for fact in fresh.iter().filter(|f| f.key.ends_with(":open")) {
            self.end_occurrence(&fact.key);
        }
        (fresh, cleared)
    }

    /// What `source` reported is over (the alert was fixed, the deployment
    /// went green, the health check passes again). Memory keeps that it was
    /// reported, but no longer blocks the source: if it happens again, that
    /// is a new occurrence and worth raising.
    pub fn end_occurrence(&mut self, source: &str) {
        // Written off as "left alone", and now it is over: the user dealt
        // with it where doppel could not see. Not a sign of disinterest.
        let mut handled = Vec::new();
        for item in self
            .items
            .iter_mut()
            .filter(|i| i.status == ItemStatus::Ignored && i.sources.iter().any(|s| s == source))
        {
            item.handled_outside = true;
            handled.push(item.id.clone());
        }
        for entry in &mut self.memory {
            if handled.contains(&entry.id) && entry.response == Response::Rejected {
                entry.response = Response::None;
            }
            entry.sources.retain(|s| s != source);
        }
        for item in self.items.iter_mut().filter(|i| !i.status.is_live()) {
            item.sources.retain(|s| s != source);
        }
    }

    /// The user opened the inbox. The open cards in `shown` — every open
    /// card when `shown` is `None` — have been in front of them once more
    /// (counted once per day). A card below the fold was not: "left alone"
    /// is only learned from what was actually on screen.
    pub fn mark_seen(&mut self, now_ms: u64, shown: Option<&[String]>) {
        self.seen_at_ms = now_ms;
        let day = now_ms / (24 * 60 * 60 * 1000);
        for item in &mut self.items {
            if shown.is_some_and(|ids| !ids.contains(&item.id)) {
                continue;
            }
            if item.status == ItemStatus::Open && item.last_seen_day != day {
                item.last_seen_day = day;
                item.seen_days += 1;
            }
        }
    }

    /// Attach a stronger agent's report to an item.
    pub fn set_research(&mut self, id: &str, report: &str, origin: Origin, now_ms: u64) -> bool {
        let Some(item) = self.item_mut(id) else {
            return false;
        };
        item.research = Some(clip(report, MAX_RESEARCH_CHARS));
        item.research_origin = origin;
        item.updated_at_ms = now_ms;
        true
    }

    /// An investigation found the item is not a real problem here: retire
    /// it the way a `retire` does, with the reason as its note. Restorable
    /// ([`Self::restore`]). Returns whether it was live and is closed now.
    pub fn close_unfounded(&mut self, id: &str, line: &str, now_ms: u64) -> bool {
        let Some(item) = self.item_mut(id) else {
            return false;
        };
        if !item.status.is_live() {
            return false;
        }
        let line = line.trim().trim_end_matches('.').trim_end();
        item.status = ItemStatus::Retired;
        item.snoozed_until_ms = None;
        item.note = Some(clip(
            &redact_text(&format!("Investigated: not a real problem. {line}.")),
            MAX_NOTE_CHARS,
        ));
        item.updated_at_ms = now_ms;
        true
    }

    /// Open items the user has not seen yet — what lights the dot.
    pub fn unseen_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.status == ItemStatus::Open && i.created_at_ms > self.seen_at_ms)
            .count()
    }

    /// The item an op names.
    fn op_item(&mut self, op: &DoppelOp) -> Result<&mut DoppelItem, Refusal> {
        let id = op.id.as_deref().map(str::trim).unwrap_or_default();
        if id.is_empty() {
            return Err(Refusal::Invalid);
        }
        self.item_mut(id).ok_or(Refusal::NotFound)
    }

    fn apply_claim(
        &mut self,
        op: &DoppelOp,
        live_sessions: &[String],
        now_ms: u64,
    ) -> Result<String, Refusal> {
        let Some(session) = non_empty(op.session.as_deref()) else {
            return Err(Refusal::Invalid);
        };
        if !live_sessions.contains(&session) {
            return Err(Refusal::NotFound);
        }
        let item = self.op_item(op)?;
        if item.status != ItemStatus::Open {
            return Err(Refusal::WrongState);
        }
        item.status = ItemStatus::Claimed;
        item.claimed_by = Some(session);
        item.claimed_by_look = true;
        item.updated_at_ms = now_ms;
        Ok(item.id.clone())
    }

    fn apply_close(
        &mut self,
        op: &DoppelOp,
        to: ItemStatus,
        now_ms: u64,
    ) -> Result<String, Refusal> {
        if to == ItemStatus::Done {
            self.resolvable(op)?;
        }
        let item = self.op_item(op)?;
        if !matches!(
            item.status,
            ItemStatus::Open | ItemStatus::Claimed | ItemStatus::Landed
        ) {
            return Err(Refusal::WrongState);
        }
        item.status = to;
        item.note = non_empty(op.note.as_deref()).map(|n| clip(&redact_text(&n), MAX_NOTE_CHARS));
        item.updated_at_ms = now_ms;
        Ok(item.id.clone())
    }

    /// Whether a `resolve` may close the item `op` names: the run says what
    /// it checked, nothing that raised the item still reports it, and the
    /// pull request of its fix is not open. A model's word alone closes
    /// nothing that a watch, a health check or a pull request contradicts.
    fn resolvable(&self, op: &DoppelOp) -> Result<(), Refusal> {
        let id = op.id.as_deref().map(str::trim).unwrap_or_default();
        if id.is_empty() {
            return Err(Refusal::Invalid);
        }
        let item = self
            .items
            .iter()
            .find(|i| i.id == id)
            .ok_or(Refusal::NotFound)?;
        if !matches!(
            item.status,
            ItemStatus::Open | ItemStatus::Claimed | ItemStatus::Landed
        ) {
            return Err(Refusal::WrongState);
        }
        if non_empty(op.note.as_deref()).is_none() {
            return Err(Refusal::NoCheck);
        }
        if item
            .sources
            .iter()
            .any(|key| !key.ends_with(":open") && self.still_reported(key))
        {
            return Err(Refusal::StillReported);
        }
        if item.pr.as_ref().is_some_and(|pr| pr.state == "open") {
            return Err(Refusal::PrOpen);
        }
        Ok(())
    }

    /// Whether the report under `key` is still current: a watch fact that
    /// has not cleared, or a health check (`operations:<probe id>`) whose
    /// last run failed. Probe results are journalled under that key but
    /// never become a fact, so they are read from the probe itself. A
    /// paused probe no longer runs, so its last result says nothing.
    pub(crate) fn still_reported(&self, key: &str) -> bool {
        if self.facts.contains_key(key) {
            return true;
        }
        key.strip_prefix(super::WATCH_OPERATIONS)
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(|probe_id| {
                self.knowledge
                    .runnable_probes()
                    .any(|p| p.id == probe_id && p.last_run_ms > 0 && p.last_exit != Some(0))
            })
    }

    fn apply_reopen(&mut self, op: &DoppelOp, now_ms: u64) -> Result<String, Refusal> {
        let item = self.op_item(op)?;
        // Only work the observer was asked to verify can be reopened by it.
        // Done / dismissed are the user's (or a previous verdict's) to keep.
        if item.status != ItemStatus::Landed {
            return Err(Refusal::WrongState);
        }
        reopen(item);
        item.claimed_by = None;
        item.claimed_harness = None;
        item.claimed_by_look = false;
        item.note = non_empty(op.note.as_deref()).map(|n| clip(&redact_text(&n), MAX_NOTE_CHARS));
        item.updated_at_ms = now_ms;
        Ok(item.id.clone())
    }

    /// A prompt was submitted to `session`. A `doppel:<id>` marker — the
    /// first line of doppel's launch prompts, where raum's 4 KB cut of a
    /// stored prompt cannot remove it — is an exact claim, no inference
    /// involved. Returns `true` when an item changed.
    pub fn note_prompt(
        &mut self,
        session: &str,
        harness: Option<AgentKind>,
        text: &str,
        now_ms: u64,
    ) -> bool {
        let mut changed = false;
        for id in marker_ids(text) {
            let Some(item) = self.item_mut(&id) else {
                continue;
            };
            if matches!(
                item.status,
                ItemStatus::Open | ItemStatus::Landed | ItemStatus::Snoozed
            ) || (item.status == ItemStatus::Claimed
                && item.claimed_by.as_deref() != Some(session))
            {
                item.status = ItemStatus::Claimed;
                item.claimed_by = Some(session.to_string());
                item.claimed_harness = harness;
                // The marker is only in prompts launched from the card.
                item.claimed_by_look = false;
                item.snoozed_until_ms = None;
                item.updated_at_ms = now_ms;
                changed = true;
            }
        }
        changed
    }

    /// A prompt by `author` reached `session`. When that session runs a fix
    /// raum publishes and neither doppel (its launch brief) nor raum (text it
    /// composed) wrote the prompt, the developer took the fix over: raum
    /// stops publishing it. `author` comes from the delivery record, never
    /// from the text, so a typed prompt that quotes the claim marker still
    /// counts. Returns whether an item changed.
    pub fn note_fix_prompt(&mut self, session: &str, author: PromptAuthor, now_ms: u64) -> bool {
        if matches!(author, PromptAuthor::Doppel | PromptAuthor::Raum) {
            return false;
        }
        let mut changed = false;
        for item in &mut self.items {
            if item.fix_session.as_deref() == Some(session)
                && item.fix_destination.is_some()
                && !item.fix_taken_over
            {
                item.fix_taken_over = true;
                item.updated_at_ms = now_ms;
                changed = true;
            }
        }
        changed
    }

    /// `session` finished a turn: everything it had claimed has *landed* and
    /// waits for the observer to verify. Returns `true` when an item changed.
    pub fn note_session_completed(&mut self, session: &str, now_ms: u64) -> bool {
        let mut changed = false;
        for item in &mut self.items {
            if item.status == ItemStatus::Claimed && item.claimed_by.as_deref() == Some(session) {
                item.status = ItemStatus::Landed;
                item.updated_at_ms = now_ms;
                changed = true;
            }
        }
        changed
    }

    /// Time-driven housekeeping: wake snoozed items, retire stale open ones.
    /// Returns `true` when an item changed.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        // A mute doppel taught itself is on probation, not for good: after
        // a month the watch is raised again and judged afresh.
        let expired: Vec<String> = self
            .rules
            .iter()
            .filter(|r| r.learned && now_ms.saturating_sub(r.created_at_ms) > LEARNED_MUTE_MS)
            .map(|r| r.id.clone())
            .collect();
        for id in expired {
            changed |= self.remove_rule(&id, now_ms);
        }
        // A clock that ran ahead and was set back.
        changed |= self.activity.clamp_future(now_ms);
        changed |= self.clamp_future_runs(now_ms);
        changed |= !self.expire_unjudged(now_ms).is_empty();
        for item in &mut self.items {
            match item.status {
                ItemStatus::Snoozed if item.snoozed_until_ms.is_none_or(|t| t <= now_ms) => {
                    reopen(item);
                    item.snoozed_until_ms = None;
                    item.updated_at_ms = now_ms;
                    changed = true;
                }
                // Left alone: it was in front of the user on several days
                // over at least a week and they did nothing with it. One
                // glance, or being away, teaches nothing. A risk is never
                // written off as "not interested".
                ItemStatus::Open
                    if item.kind != ItemKind::Risk
                        && item.seen_days >= SEEN_DAYS_TO_IGNORE
                        && now_ms.saturating_sub(item.created_at_ms) > IGNORE_AFTER_MS =>
                {
                    item.status = ItemStatus::Ignored;
                    item.note = Some("Seen several times and left alone.".to_string());
                    item.updated_at_ms = now_ms;
                    changed = true;
                }
                // A claim that went nowhere — the session never reported
                // in, or died — must not hold a slot forever. A fix whose
                // pull request is still open is not stuck: the PR waits
                // for review, and reopening would let a look start a second
                // fix next to it.
                ItemStatus::Claimed | ItemStatus::Landed
                    if now_ms.saturating_sub(item.updated_at_ms) > STUCK_AFTER_MS
                        && item.pr.as_ref().is_none_or(|pr| pr.state != "open") =>
                {
                    reopen(item);
                    item.claimed_by = None;
                    item.claimed_by_look = false;
                    item.note = Some("The session working on this went quiet.".to_string());
                    item.updated_at_ms = now_ms;
                    changed = true;
                }
                // A risk does not go away because nobody looked: it stays
                // until it is handled, dismissed, or its cause ends.
                ItemStatus::Open
                    if item.kind != ItemKind::Risk
                        && now_ms.saturating_sub(item.updated_at_ms) > ITEM_TTL_MS =>
                {
                    item.status = ItemStatus::Retired;
                    item.note = Some("Aged out without action.".to_string());
                    item.updated_at_ms = now_ms;
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    pub fn dismiss(&mut self, id: &str, reason: DismissReason, now_ms: u64) -> bool {
        let Some(item) = self.item_mut(id) else {
            return false;
        };
        item.status = if reason == DismissReason::AlreadyDone {
            ItemStatus::Done
        } else {
            ItemStatus::Dismissed
        };
        item.dismiss_reason = Some(reason);
        item.updated_at_ms = now_ms;
        true
    }

    pub fn snooze(&mut self, id: &str, until_ms: u64, now_ms: u64) -> bool {
        let Some(item) = self.item_mut(id) else {
            return false;
        };
        if !item.status.is_live() {
            return false;
        }
        item.status = ItemStatus::Snoozed;
        item.snoozed_until_ms = Some(until_ms);
        item.updated_at_ms = now_ms;
        true
    }

    /// A card the developer asked for in the chat: a next step, open, with
    /// no watch (so no mute matches it, learned or theirs, and no limit on
    /// what a look adds applies). Refused when a live card has the same
    /// title. Returns its id.
    pub fn add_requested(
        &mut self,
        task: RequestedTask<'_>,
        now_ms: u64,
    ) -> Result<String, &'static str> {
        let title = clip(&redact_text(task.title.trim()), MAX_TITLE_CHARS);
        if title.is_empty() {
            return Err("it has no title");
        }
        let key = title_key(&title);
        if self
            .items
            .iter()
            .any(|i| i.status.is_live() && title_key(&i.title) == key)
        {
            return Err(ALREADY_ON_THE_LIST);
        }
        let prompt = clip(&redact_text(task.prompt.trim()), MAX_PROMPT_CHARS);
        let item = DoppelItem {
            id: self.fresh_id(&title, now_ms),
            why: clip(&redact_text(task.why.trim()), MAX_WHY_CHARS),
            prompt: if prompt.is_empty() {
                title.clone()
            } else {
                prompt
            },
            title,
            kind: ItemKind::Next,
            evidence: vec![format!("Asked for in the chat (#{})", task.message_seq)],
            status: ItemStatus::Open,
            requested_seq: Some(task.message_seq),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            ..DoppelItem::default()
        };
        let id = item.id.clone();
        self.items.push(item);
        Ok(id)
    }

    /// The live card with `title`, compared as [`Self::add_requested`]
    /// compares a new one: the card asking for it again would land on.
    #[must_use]
    pub fn live_titled(&self, title: &str) -> Option<&DoppelItem> {
        let key = title_key(&clip(&redact_text(title.trim()), MAX_TITLE_CHARS));
        self.items
            .iter()
            .find(|i| i.status.is_live() && title_key(&i.title) == key)
    }

    /// Take back a card added from the chat: retired with "Taken back.",
    /// only while it is open and nothing was started on it (no session, no
    /// investigation, no fix).
    pub fn remove_requested(&mut self, id: &str, now_ms: u64) -> bool {
        let Some(item) = self.item_mut(id) else {
            return false;
        };
        let untouched = item.status == ItemStatus::Open
            && !item.dispatched
            && item.claimed_by.is_none()
            && item.claimed_harness.is_none()
            && item.research.is_none()
            && !item.research_requested;
        if !untouched {
            return false;
        }
        item.status = ItemStatus::Retired;
        item.note = Some("Taken back.".to_string());
        item.updated_at_ms = now_ms;
        true
    }

    /// User puts a closed or snoozed item back on the doppel.
    pub fn restore(&mut self, id: &str, now_ms: u64) -> bool {
        let Some(item) = self.item_mut(id) else {
            return false;
        };
        reopen(item);
        item.claimed_by = None;
        item.claimed_harness = None;
        item.claimed_by_look = false;
        item.handled_outside = false;
        item.snoozed_until_ms = None;
        item.dismiss_reason = None;
        item.note = None;
        item.updated_at_ms = now_ms;
        true
    }

    /// Keep `run` in the history and book it into its day. The first run
    /// booked into a ledger that has no tally yet books the runs the
    /// history still keeps first, so the week after the upgrade does not
    /// start empty.
    pub fn record_run(&mut self, run: RunRecord) {
        self.clamp_future_runs(run.at_ms);
        if self.days.is_empty() {
            for kept in &self.runs {
                crate::doppel::tally::book(&mut self.days, kept);
            }
        }
        crate::doppel::tally::book(&mut self.days, &run);
        let cutoff = run.at_ms.saturating_sub(RUN_HISTORY_MS);
        self.runs.push(run);
        self.runs.retain(|r| r.at_ms >= cutoff);
        if self.runs.len() > MAX_RUN_HISTORY {
            let drop = self.runs.len() - MAX_RUN_HISTORY;
            self.runs.drain(..drop);
        }
    }

    /// Runs recorded while the clock ran ahead count as run `now_ms`: they
    /// cost what they cost, but a run "tomorrow" must not use up every day's
    /// budget until real time catches up. Returns whether any moved.
    fn clamp_future_runs(&mut self, now_ms: u64) -> bool {
        let mut changed = false;
        for run in self.runs.iter_mut().filter(|r| r.at_ms > now_ms) {
            run.at_ms = now_ms;
            changed = true;
        }
        changed
    }

    /// Observer runs since `since_ms` (failed ones included — they cost too).
    pub fn runs_since(&self, since_ms: u64) -> usize {
        self.runs.iter().filter(|r| r.at_ms >= since_ms).count()
    }

    /// Drop the oldest closed items beyond [`MAX_CLOSED_ITEMS`].
    fn prune(&mut self) {
        let closed = self.items.iter().filter(|i| !i.status.is_live()).count();
        if closed <= MAX_CLOSED_ITEMS {
            return;
        }
        let mut closed_ages: Vec<u64> = self
            .items
            .iter()
            .filter(|i| !i.status.is_live())
            .map(|i| i.updated_at_ms)
            .collect();
        closed_ages.sort_unstable();
        let cutoff = closed_ages[closed - MAX_CLOSED_ITEMS];
        self.items
            .retain(|i| i.status.is_live() || i.updated_at_ms >= cutoff);
    }

    pub(crate) fn fresh_id(&self, title: &str, now_ms: u64) -> String {
        let mut salt = 0u32;
        loop {
            let mut h = Sha256::new();
            h.update(title.as_bytes());
            h.update(now_ms.to_le_bytes());
            h.update(salt.to_le_bytes());
            let digest = h.finalize();
            let id = format!("{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2]);
            // Memory and lessons too: memory is matched by id when doppel
            // learns from responses, so a reused id would inherit a verdict.
            if !self.items.iter().any(|i| i.id == id)
                && !self.memory.iter().any(|m| m.id == id)
                && !self.lessons.iter().any(|l| l.id == id)
                && !self.rules.iter().any(|r| r.id == id)
                && !self.knowledge.facts.iter().any(|f| f.id == id)
                && !self.knowledge.probes.iter().any(|p| p.id == id)
            {
                return id;
            }
            salt += 1;
        }
    }
}

/// Put `item` back in front of the user. Its days on screen start over:
/// they counted towards "seen several times and left alone", and an item
/// the user restored, woke from a snooze or sent back to work has not been
/// left alone since.
fn reopen(item: &mut DoppelItem) {
    item.status = ItemStatus::Open;
    item.seen_days = 0;
    item.last_seen_day = 0;
}

fn digest_of(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for part in parts {
        h.update(part.as_bytes());
        h.update([0]);
    }
    h.finalize().iter().take(8).fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The line raum appends to a launch prompt so the claim is exact.
/// The file an evidence pointer names, and the line if it gives one:
/// `src/app.rs:42` → `("src/app.rs", Some(42))`. `None` for anything that is
/// not a path — a quote, a URL, a commit, an advisory id.
pub fn evidence_path(evidence: &str) -> Option<(String, Option<usize>)> {
    let token = evidence
        .trim()
        .trim_matches('`')
        .split_whitespace()
        .next()?
        .trim_matches(|c| matches!(c, '`' | ',' | ';' | '(' | ')'));
    if token.contains("://") || token.len() > 200 {
        return None;
    }
    let (path, line) = match token.split_once(':') {
        Some((path, rest)) => {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            (path, digits.parse::<usize>().ok())
        }
        None => (token, None),
    };
    let plain = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '@' | '+' | '-'));
    let name = path.rsplit('/').next().unwrap_or(path);
    let has_extension = name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && (1..=6).contains(&ext.len()));
    // `a/b` alone could be `owner/repo` or a branch; a file needs a name
    // with an extension, or a line number.
    (plain && !path.is_empty() && (has_extension || (path.contains('/') && line.is_some())))
        .then(|| (path.trim_start_matches("./").to_string(), line))
}

/// Check the file pointers a look gave as evidence against the working
/// tree. `lines(path)` is the file's line count, `None` when it does not
/// exist. A pointer to a missing file, or past the end of one, is dropped;
/// an `add` whose every file pointer was made up is dropped whole — a cheap
/// model that invents its evidence has not found anything. Returns how many
/// ops were dropped.
pub fn verify_evidence(ops: &mut DoppelOps, lines: impl Fn(&str) -> Option<usize>) -> u32 {
    let mut dropped = 0;
    ops.ops.retain_mut(|op| {
        if op.op.trim() != "add" {
            return true;
        }
        let Some(evidence) = op.evidence.as_mut() else {
            return true;
        };
        let mut pointers = 0;
        let mut held = 0;
        evidence.retain(|e| {
            let Some((path, line)) = evidence_path(e) else {
                return true;
            };
            pointers += 1;
            let ok = lines(&path).is_some_and(|n| line.is_none_or(|l| l <= n.max(1)));
            held += usize::from(ok);
            ok
        });
        if pointers > 0 && held == 0 {
            dropped += 1;
            return false;
        }
        true
    });
    dropped
}

pub fn claim_marker(id: &str) -> String {
    format!("doppel:{id}")
}

/// Every `doppel:<6 hex>` marker in `text`.
fn marker_ids(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("doppel:") {
        let tail = &rest[at + "doppel:".len()..];
        let id: String = tail.chars().take_while(char::is_ascii_hexdigit).collect();
        if id.len() == 6 {
            out.push(id.to_ascii_lowercase());
        }
        rest = tail;
    }
    out
}

/// Case/punctuation-insensitive title identity, so the observer cannot
/// re-propose a dismissed item by rewording its capitalisation.
pub(crate) fn title_key(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn non_empty(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Trim, collapse to at most `max` chars (never splitting a char).
pub(crate) fn clip(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod outside_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doppel::model::RevertPr;

    #[test]
    fn record_run_backfills_the_kept_runs_once() {
        use crate::doppel::tally::DAY_MS;
        let now = 50 * DAY_MS + 1_000;
        // A ledger from before the tally: two days of history, no days.
        let mut ledger = Ledger {
            runs: vec![
                RunRecord {
                    at_ms: now - DAY_MS,
                    cost_usd: Some(0.25),
                    ..RunRecord::default()
                },
                RunRecord {
                    at_ms: now - 10,
                    ..RunRecord::default()
                },
            ],
            ..Ledger::default()
        };
        ledger.record_run(RunRecord {
            at_ms: now,
            ..RunRecord::default()
        });
        let today = now / DAY_MS;
        assert_eq!(ledger.days[&(today - 1)].looks, 1);
        assert_eq!(ledger.days[&(today - 1)].cost_micros, 250_000);
        assert_eq!(ledger.days[&today].looks, 2);
        // The next run books itself only: the kept runs are not counted
        // again.
        ledger.record_run(RunRecord {
            at_ms: now + 5,
            ..RunRecord::default()
        });
        assert_eq!(ledger.days[&(today - 1)].looks, 1);
        assert_eq!(ledger.days[&today].looks, 3);
        assert_eq!(ledger.runs.len(), 4);
    }

    fn add(title: &str) -> DoppelOp {
        DoppelOp {
            op: "add".into(),
            title: Some(title.into()),
            why: Some("because".into()),
            evidence: Some(vec!["src/a.rs:1".into()]),
            ..DoppelOp::default()
        }
    }

    impl DoppelOp {
        fn with_op(self, kind: &str) -> Self {
            Self {
                op: kind.into(),
                ..self
            }
        }
    }

    fn op(kind: &str, id: &str) -> DoppelOp {
        DoppelOp {
            op: kind.into(),
            id: Some(id.into()),
            note: Some("note".into()),
            ..DoppelOp::default()
        }
    }

    fn ledger_with(titles: &[&str]) -> Ledger {
        let mut l = Ledger::default();
        for (i, t) in titles.iter().enumerate() {
            let ops = DoppelOps {
                ops: vec![add(t)],
                ..DoppelOps::default()
            };
            let r = l.apply_ops(
                &ops,
                LedgerLimits {
                    max_open: 50,
                    ..LedgerLimits::default()
                },
                1000 + i as u64,
            );
            assert_eq!(r.added, 1, "{t}");
        }
        l
    }

    #[test]
    fn add_requires_title_why_and_evidence() {
        let mut l = Ledger::default();
        let mut no_evidence = add("Write tests");
        no_evidence.evidence = Some(vec!["  ".into()]);
        let mut no_why = add("Write docs");
        no_why.why = None;
        let ops = DoppelOps {
            ops: vec![no_evidence, no_why],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(&ops, LedgerLimits::default(), 1);
        assert_eq!((r.added, r.rejected), (0, 2));
        assert!(l.items.is_empty());
    }

    #[test]
    fn add_respects_cap_and_per_run_limit() {
        let mut l = Ledger::default();
        let ops = DoppelOps {
            ops: vec![add("one"), add("two"), add("three")],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(
            &ops,
            LedgerLimits {
                max_open: 5,
                ..LedgerLimits::default()
            },
            1,
        );
        assert_eq!((r.added, r.rejected), (2, 1));

        let ops = DoppelOps {
            ops: vec![add("three"), add("four")],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(
            &ops,
            LedgerLimits {
                max_open: 3,
                ..LedgerLimits::default()
            },
            2,
        );
        assert_eq!((r.added, r.rejected), (1, 1));
        assert_eq!(l.live_count(), 3);
    }

    #[test]
    fn dismissed_item_is_not_proposed_again() {
        let mut l = ledger_with(&["Add retry tests"]);
        let id = l.items[0].id.clone();
        assert!(l.dismiss(&id, DismissReason::NotWanted, 5));
        let ops = DoppelOps {
            ops: vec![add("add RETRY tests.")],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(&ops, LedgerLimits::default(), 6);
        assert_eq!((r.added, r.rejected), (0, 1));
    }

    #[test]
    fn marker_claims_then_completion_lands_then_observer_resolves() {
        let mut l = ledger_with(&["Fix flaky test"]);
        let id = l.items[0].id.clone();
        let prompt = format!("Fix the flaky test.\n\n({})", claim_marker(&id));
        assert!(l.note_prompt("s1", Some(AgentKind::Codex), &prompt, 10));
        assert_eq!(l.items[0].status, ItemStatus::Claimed);
        assert_eq!(l.items[0].claimed_by.as_deref(), Some("s1"));

        // Another session finishing does not land it.
        assert!(!l.note_session_completed("s2", 11));
        assert!(l.note_session_completed("s1", 12));
        assert_eq!(l.items[0].status, ItemStatus::Landed);

        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![op("resolve", &id)],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            13,
        );
        assert_eq!(r.resolved, 1);
        assert_eq!(l.items[0].status, ItemStatus::Done);
        assert_eq!(l.items[0].note.as_deref(), Some("note"));
    }

    #[test]
    fn observer_can_reopen_only_landed_items() {
        let mut l = ledger_with(&["a", "b"]);
        let (a, b) = (l.items[0].id.clone(), l.items[1].id.clone());
        l.note_prompt("s", None, &claim_marker(&a), 2);
        l.note_session_completed("s", 3);
        l.dismiss(&b, DismissReason::Wrong, 3);
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![op("reopen", &a), op("reopen", &b), op("resolve", &b)],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            4,
        );
        assert_eq!((r.reopened, r.rejected), (1, 2));
        assert_eq!(l.items[0].status, ItemStatus::Open);
        assert_eq!(l.items[1].status, ItemStatus::Dismissed);
    }

    #[test]
    fn model_claim_needs_open_item_and_session() {
        let mut l = ledger_with(&["a"]);
        let id = l.items[0].id.clone();
        let mut claim = op("claim", &id);
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![claim.clone()],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            2,
        );
        assert_eq!(r.rejected, 1);
        claim.session = Some("raum-claude-1".into());
        let live = ["raum-claude-1".to_string()];
        let with_live = LedgerLimits {
            live_sessions: &live,
            ..LedgerLimits::default()
        };
        // Only a session that is running right now can be named.
        let mut ghost = claim.clone();
        ghost.session = Some("raum-claude-9".into());
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![ghost, claim.clone()],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            3,
        );
        assert_eq!((r.claimed, r.rejected), (0, 2), "no live sessions given");
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![claim],
                ..DoppelOps::default()
            },
            with_live,
            3,
        );
        assert_eq!(r.claimed, 1);
        assert_eq!(l.items[0].status, ItemStatus::Claimed);
    }

    #[test]
    fn tick_wakes_snoozed_and_retires_stale() {
        let mut l = ledger_with(&["a", "b"]);
        let (a, b) = (l.items[0].id.clone(), l.items[1].id.clone());
        assert!(l.snooze(&a, 5000, 2000));
        assert!(!l.tick(4000));
        assert!(l.tick(5000));
        assert_eq!(l.items[0].status, ItemStatus::Open);
        assert!(l.tick(5000 + ITEM_TTL_MS + 10_000));
        assert_eq!(l.item_mut(&b).unwrap().status, ItemStatus::Retired);
    }

    /// An item put back in front of the user starts its "seen and left
    /// alone" count over; otherwise the next tick writes it off again.
    #[test]
    fn restored_and_woken_items_are_not_ignored_again_at_once() {
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let mut l = ledger_with(&["a", "b"]);
        let (a, b) = (l.items[0].id.clone(), l.items[1].id.clone());
        for day in 1..=u64::from(SEEN_DAYS_TO_IGNORE) {
            l.mark_seen(day * DAY, None);
        }
        let later = IGNORE_AFTER_MS + 10 * DAY;
        // Seen on several days, a week old: written off as ignored.
        assert!(l.snooze(&b, later, later - DAY));
        assert!(l.tick(later - DAY));
        assert_eq!(l.item_mut(&a).unwrap().status, ItemStatus::Ignored);

        // Restored by the user: open, and still open after the next tick.
        assert!(l.restore(&a, later));
        // Woken from its snooze: open, not ignored on the same tick.
        l.tick(later);
        for id in [&a, &b] {
            assert_eq!(l.item_mut(id).unwrap().status, ItemStatus::Open, "{id}");
            assert_eq!(l.item_mut(id).unwrap().response(), Response::None);
        }
    }

    /// A fix whose pull request waits for review is not a stuck claim: it
    /// stays out of the looks' reach instead of going back to Open.
    #[test]
    fn a_claim_with_an_open_pull_request_is_not_stuck() {
        let mut l = ledger_with(&["a", "b"]);
        let (a, b) = (l.items[0].id.clone(), l.items[1].id.clone());
        for id in [&a, &b] {
            assert!(l.note_prompt("s1", None, &format!("go doppel:{id}"), 2000));
        }
        l.item_mut(&a).unwrap().pr = Some(FixPr {
            number: 7,
            url: String::new(),
            state: "open".into(),
            checks: "pending".into(),
            ..FixPr::default()
        });
        assert!(l.tick(2000 + STUCK_AFTER_MS + 1));
        assert_eq!(l.item_mut(&a).unwrap().status, ItemStatus::Claimed);
        assert_eq!(l.item_mut(&b).unwrap().status, ItemStatus::Open);
    }

    /// An escalation is only handed out for an item still open at the end
    /// of the run: a later add may have evicted it.
    #[test]
    fn an_item_evicted_in_the_same_run_is_not_escalated() {
        let mut next = add("Tidy the config loader");
        next.kind = Some("next".into());
        next.mode = Some("fix".into());
        let mut risk = add("Production deploy is failing");
        risk.kind = Some("risk".into());
        let mut l = Ledger::default();
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![next, risk],
                ..DoppelOps::default()
            },
            LedgerLimits {
                max_open: 1,
                ..LedgerLimits::default()
            },
            1,
        );
        assert_eq!(r.added, 2);
        assert_eq!(l.items[0].status, ItemStatus::Retired);
        assert!(r.escalations.is_empty(), "{:?}", r.escalations);
    }

    #[test]
    fn fresh_ids_do_not_reuse_remembered_ones() {
        let mut l = Ledger::default();
        let taken = l.fresh_id("t", 1);
        l.memory.push(Reported {
            id: taken.clone(),
            ..Reported::default()
        });
        assert_ne!(l.fresh_id("t", 1), taken);
    }

    #[test]
    fn item_text_is_stored_redacted() {
        let mut l = Ledger::default();
        let mut leak = add("Rotate DB_PASSWORD=hunter2 before launch");
        leak.evidence = Some(vec![".env:3 STRIPE_SECRET=sk_live_abcdefghijklmnop".into()]);
        l.apply_ops(
            &DoppelOps {
                ops: vec![leak],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            1,
        );
        let item = &l.items[0];
        assert!(!item.title.contains("hunter2") && !item.prompt.contains("hunter2"));
        assert!(!item.evidence[0].contains("sk_live"));
    }

    #[test]
    fn unknown_ops_and_ids_are_rejected_without_effect() {
        let mut l = ledger_with(&["a"]);
        let before = l.clone();
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![op("delete", "zzzzzz"), op("resolve", "nope00")],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            9,
        );
        assert_eq!(r.rejected, 2);
        assert!(!r.changed());
        assert_eq!(l, before);
    }

    #[test]
    fn closed_items_are_pruned_oldest_first() {
        let titles: Vec<String> = (0..MAX_CLOSED_ITEMS + 5)
            .map(|i| format!("item {i}"))
            .collect();
        let refs: Vec<&str> = titles.iter().map(String::as_str).collect();
        let mut l = ledger_with(&refs);
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        for (i, id) in ids.iter().enumerate() {
            l.dismiss(id, DismissReason::NotWanted, 10_000 + i as u64);
        }
        l.apply_ops(&DoppelOps::default(), LedgerLimits::default(), 99_999);
        assert_eq!(l.items.len(), MAX_CLOSED_ITEMS);
        assert_eq!(l.items[0].title, "item 5");
    }

    #[test]
    fn no_run_changes_standing_instructions_through_its_ops() {
        let mut l = Ledger::default();
        let rule = DoppelOp {
            op: "rule".into(),
            note: Some("Do not flag Dependabot PRs".into()),
            watch: Some("dependabot_prs".into()),
            ..DoppelOp::default()
        };
        let ops = DoppelOps {
            ops: vec![rule],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(&ops, LedgerLimits::default(), 1);
        assert_eq!((r.rules, r.rejected), (0, 1));
        assert_eq!(r.outcomes[0].result, Err(Refusal::NotHere));
        assert!(l.rules.is_empty() && !l.is_muted("dependabot_prs"));

        // Only code applying the developer's message adds or drops one.
        let id = l
            .try_add_rule("Do not flag Dependabot PRs", Some("dependabot_prs"), 2)
            .unwrap();
        assert!(l.is_muted("dependabot_prs"));
        let unrule = DoppelOps {
            ops: vec![op("unrule", &id)],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(&unrule, LedgerLimits::default(), 3);
        assert_eq!(r.outcomes[0].result, Err(Refusal::NotHere));
        assert!(l.is_muted("dependabot_prs"));
    }

    #[test]
    fn unknown_watch_in_a_rule_is_kept_as_text_only() {
        let mut l = Ledger::default();
        assert!(l.add_rule("Be brief", Some("not_a_watch"), 1).is_some());
        assert_eq!(l.rules[0].watch, None);
        assert!(l.add_rule("   ", None, 2).is_none());
    }

    #[test]
    fn muted_watch_cannot_add_items() {
        let mut l = Ledger::default();
        l.add_rule("no alerts", Some("security_alerts"), 1);
        let mut from_watch = add("Upgrade lodash for CVE-2020-8203");
        from_watch.watch = Some("security_alerts".into());
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![from_watch],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            2,
        );
        assert_eq!((r.added, r.rejected), (0, 1));
    }

    #[test]
    fn a_fix_takes_the_cards_one_change_settles_along() {
        let titles = [
            "Fix the refund rounding",
            "Add the refund rounding test",
            "Stop the refund log spam",
            "From an issue",
            "Declined before",
            "Another worktree",
            "From outside text",
        ];
        let mut l = ledger_with(&titles);
        l.items[1].sources = vec!["ci:main".into()];
        l.items[1].evidence = vec!["tests/refund.rs:12".into()];
        l.items[3].watch = Some(super::super::WATCH_ISSUES.into());
        l.items[4].fix_declined = true;
        l.items[5].worktree = Some("/w/other".into());
        l.items[6].outside_input = true;
        let mut other_stage = add("Deploy the refund service");
        other_stage.kind = Some("risk".into());
        l.apply_ops(
            &DoppelOps {
                ops: vec![other_stage],
                ..DoppelOps::default()
            },
            LedgerLimits {
                max_open: 50,
                ..LedgerLimits::default()
            },
            8,
        );
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        l.items[7].source_stage = Some(crate::doppel::Stage::Operate);
        assert_ne!(l.items[7].work_stage(), l.items[0].work_stage());
        let mut esc = op("escalate", &ids[0]);
        esc.mode = Some("fix".into());
        esc.with = Some(ids[1..].iter().cloned().chain(["nope00".into()]).collect());
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![esc],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            9,
        );
        assert_eq!(r.joined, 2);
        assert!(r.changed());
        let host = &l.items[0];
        assert_eq!(
            host.joined
                .iter()
                .map(|j| j.title.as_str())
                .collect::<Vec<_>>(),
            vec!["Add the refund rounding test", "Stop the refund log spam"]
        );
        assert!(host.sources.contains(&"ci:main".to_string()));
        assert!(host.evidence.contains(&"tests/refund.rs:12".to_string()));
        for joined in &l.items[1..3] {
            assert_eq!(joined.status, ItemStatus::Retired);
            assert_eq!(joined.joined_into.as_deref(), Some(ids[0].as_str()));
            assert_eq!(joined.closed_at_ms, 9);
        }
        for kept in &l.items[3..] {
            assert_eq!(kept.status, ItemStatus::Open, "{}", kept.title);
        }
        // A card that joined cannot be a host; an investigation takes the
        // same cards along as a fix.
        assert!(l.join_cards(&ids[1], &[ids[3].clone()], 10).is_empty());
        l.items[4].fix_declined = false;
        let mut research = op("escalate", &ids[0]);
        research.mode = Some("research".into());
        research.with = Some(vec![ids[4].clone()]);
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![research],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            11,
        );
        assert_eq!(r.joined, 1);
        // At most four join one card.
        let mut l = ledger_with(&["a", "b", "c", "d", "e", "f"]);
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        assert_eq!(l.join_cards(&ids[0], &ids[1..], 12).len(), MAX_JOINED_CARDS);
        assert!(l.join_cards(&ids[0], &ids[5..], 13).is_empty());
    }

    #[test]
    fn add_with_mode_and_escalate_request_a_stronger_agent() {
        let mut l = ledger_with(&["Existing gap"]);
        let existing = l.items[0].id.clone();
        let mut new = add("Investigate failing deploy");
        new.mode = Some("research".into());
        let mut esc = op("escalate", &existing);
        esc.mode = Some("fix".into());
        let mut bad = op("escalate", "nope00");
        bad.mode = Some("fix".into());
        let mut no_mode = op("escalate", &existing);
        no_mode.mode = Some("think harder".into());
        let r = l.apply_ops(
            &DoppelOps {
                ops: vec![new, esc, bad, no_mode],
                ..DoppelOps::default()
            },
            LedgerLimits::default(),
            9,
        );
        assert_eq!(r.rejected, 2);
        assert_eq!(r.added_ids.len(), 1);
        assert_eq!(
            r.escalations,
            vec![
                Escalation {
                    item_id: r.added_ids[0].clone(),
                    mode: EscalationMode::Research
                },
                Escalation {
                    item_id: existing,
                    mode: EscalationMode::Fix
                },
            ]
        );
    }

    fn fact(key: &str, summary: &str) -> Fact {
        Fact {
            key: key.into(),
            watch: key.split(':').next().unwrap().into(),
            summary: summary.into(),
            detail: String::new(),
            since_ms: 0,
        }
    }

    #[test]
    fn facts_are_reported_once_until_they_change_or_clear() {
        let mut l = Ledger::default();
        let a = fact("security_alerts:1", "high: lodash");
        let b = fact("ci:build", "build is red on main");
        let (fresh, cleared) = l.reconcile_facts(&["security_alerts", "ci"], &[a.clone(), b], 1);
        assert_eq!((fresh.len(), cleared.len()), (2, 0));

        // Unchanged → silent.
        let b2 = fact("ci:build", "build is red on main");
        let (fresh, cleared) = l.reconcile_facts(&["security_alerts", "ci"], &[a.clone(), b2], 2);
        assert!(fresh.is_empty() && cleared.is_empty());

        // Changed summary → reported again; missing key → cleared.
        let a2 = fact("security_alerts:1", "critical: lodash");
        let (fresh, cleared) = l.reconcile_facts(&["security_alerts", "ci"], &[a2], 3);
        assert_eq!(fresh.len(), 1);
        assert_eq!(cleared, vec!["ci:build".to_string()]);
        assert!(!l.facts.contains_key("ci:build"));
    }

    #[test]
    fn a_watch_that_did_not_run_does_not_clear_its_facts() {
        let mut l = Ledger::default();
        l.reconcile_facts(&["ci"], &[fact("ci:build", "red")], 1);
        let (fresh, cleared) = l.reconcile_facts(&["security_alerts"], &[], 2);
        assert!(fresh.is_empty() && cleared.is_empty());
        assert!(l.facts.contains_key("ci:build"));
    }

    #[test]
    fn fact_since_not_in_digest() {
        let mut l = Ledger::default();
        let opened = Fact {
            since_ms: 5,
            ..fact("pull_requests:review:7", "pull request #7 waits")
        };
        let (fresh, _) = l.reconcile_facts(&["pull_requests"], std::slice::from_ref(&opened), 100);
        assert_eq!(fresh.len(), 1);
        let state = &l.facts["pull_requests:review:7"];
        assert_eq!((state.first_seen_ms, state.since_ms), (100, 5));
        // Another date alone is not news, and the first date stays.
        let redated = Fact {
            since_ms: 9,
            ..opened.clone()
        };
        let (fresh, _) = l.reconcile_facts(&["pull_requests"], &[redated], 200);
        assert!(fresh.is_empty());
        assert_eq!(l.facts["pull_requests:review:7"].since_ms, 5);
        // A changed summary is news and still keeps the date.
        let edited = Fact {
            summary: "pull request #7 waits: new title".into(),
            ..opened
        };
        let (fresh, _) = l.reconcile_facts(&["pull_requests"], &[edited], 300);
        assert_eq!(fresh.len(), 1);
        assert_eq!(l.facts["pull_requests:review:7"].since_ms, 5);
    }

    #[test]
    fn apply_ops_ignores_focus_op() {
        // Only the focus draft reads a `focus` op (`situation::
        // accept_focus_draft`); a look or a chat turn that emits one sets
        // nothing.
        let mut l = Ledger::default();
        let before = l.clone();
        let ops = DoppelOps {
            reply: None,
            ops: vec![DoppelOp {
                op: "focus".into(),
                note: Some("Ship the importer".into()),
                kind: Some("evolve".into()),
                evidence: Some(vec!["p1".into()]),
                ..DoppelOp::default()
            }],
        };
        let report = l.apply_ops(&ops, LedgerLimits::default(), 10);
        assert!(!report.changed());
        assert!(l.situation.focus.is_none());
        assert_eq!(l, before);
    }

    #[test]
    fn since_falls_back_to_first_seen() {
        let mut l = Ledger::default();
        l.reconcile_facts(&["ci"], &[fact("ci:build", "red")], 40);
        assert_eq!(l.facts["ci:build"].since_ms, 40);
        // A fact stored before dates were kept (since 0) gets one on the
        // next poll: the source's when it gives one, else first seen.
        l.facts.get_mut("ci:build").unwrap().since_ms = 0;
        l.reconcile_facts(&["ci"], &[fact("ci:build", "red")], 50);
        assert_eq!(l.facts["ci:build"].since_ms, 40);
        l.facts.get_mut("ci:build").unwrap().since_ms = 0;
        let dated = Fact {
            since_ms: 30,
            ..fact("ci:build", "red")
        };
        let (fresh, _) = l.reconcile_facts(&["ci"], &[dated], 60);
        assert!(fresh.is_empty());
        assert_eq!(l.facts["ci:build"].since_ms, 30);
        // An old ledger without the field loads with 0.
        let old: FactState =
            serde_json::from_str(r#"{"digest":"d","firstSeenMs":7,"summary":"s"}"#).unwrap();
        assert_eq!((old.first_seen_ms, old.since_ms), (7, 0));
    }

    fn sourced(title: &str, watch: &str, source: &str) -> DoppelOp {
        let mut op = add(title);
        op.watch = Some(watch.into());
        op.sources = Some(vec![source.into()]);
        op
    }

    fn one(op: DoppelOp) -> DoppelOps {
        DoppelOps {
            ops: vec![op],
            ..DoppelOps::default()
        }
    }

    #[test]
    fn a_rejected_report_cannot_come_back_reworded() {
        let mut l = Ledger::default();
        let big = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        l.apply_ops(
            &one(sourced(
                "Fix lodash CVE",
                "security_alerts",
                "security_alerts:9",
            )),
            big,
            1,
        );
        let id = l.items[0].id.clone();
        // Still live → the same source is a duplicate whatever the title.
        let r = l.apply_ops(
            &one(sourced(
                "Patch prototype pollution",
                "security_alerts",
                "security_alerts:9",
            )),
            big,
            2,
        );
        assert_eq!(r.added, 0);
        l.dismiss(&id, DismissReason::NotWanted, 3);
        l.learn(4);
        let r = l.apply_ops(
            &one(sourced(
                "Upgrade lodash now",
                "security_alerts",
                "security_alerts:9",
            )),
            big,
            5,
        );
        assert_eq!((r.added, r.rejected), (0, 1));
        // A different alert is still welcome.
        let r = l.apply_ops(
            &one(sourced(
                "Upgrade semver",
                "security_alerts",
                "security_alerts:10",
            )),
            big,
            6,
        );
        assert_eq!(r.added, 1);
    }

    #[test]
    fn memory_outlives_the_item_and_blocks_the_same_title() {
        let mut l = ledger_with(&["Add a changelog"]);
        let id = l.items[0].id.clone();
        l.dismiss(&id, DismissReason::NotWanted, 5);
        l.learn(6);
        l.items.clear(); // as if pruned long ago
        let r = l.apply_ops(&one(add("add a CHANGELOG!")), LedgerLimits::default(), 7);
        assert_eq!((r.added, r.rejected), (0, 1));
        assert_eq!(l.memory.len(), 1);
        assert_eq!(l.memory[0].response, Response::Rejected);
    }

    #[test]
    fn left_alone_needs_several_days_in_front_of_the_user_not_one_glance() {
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let mut l = ledger_with(&["shown often", "glanced once", "never shown"]);
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        // One glance, then ten days away: nothing is learned.
        l.mark_seen(DAY, None);
        assert!(!l.tick(11 * DAY));
        assert!(l.items.iter().all(|i| i.status == ItemStatus::Open));

        // Two more visits on other days — but the second item was snoozed
        // meanwhile, so only the first was really in front of the user.
        l.item_mut(&ids[1]).unwrap().status = ItemStatus::Snoozed;
        l.item_mut(&ids[1]).unwrap().snoozed_until_ms = Some(100 * DAY);
        l.mark_seen(11 * DAY, None);
        l.mark_seen(11 * DAY + 5, None); // same day: counted once
        l.mark_seen(12 * DAY, None);
        l.item_mut(&ids[2]).unwrap().seen_days = 0;
        assert_eq!(l.items[0].seen_days, 3);
        assert!(l.tick(12 * DAY + 1));
        assert_eq!(l.items[0].status, ItemStatus::Ignored);
        assert_eq!(l.items[0].response(), Response::Rejected);
        assert_eq!(l.items[1].status, ItemStatus::Snoozed);
        assert_eq!(l.items[2].status, ItemStatus::Open);
    }

    #[test]
    fn a_report_can_be_raised_again_once_its_occurrence_is_over() {
        let mut l = Ledger::default();
        let big = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        let deploy = || {
            let mut op = sourced(
                "Production deploy is failing",
                "deployments",
                "deployments:production",
            );
            op.kind = Some("risk".into());
            op
        };
        assert_eq!(l.apply_ops(&one(deploy()), big, 1).added, 1);
        let id = l.items[0].id.clone();
        l.dismiss(&id, DismissReason::NotWanted, 2);
        l.learn(3);
        // Still failing: the user said no, it stays quiet.
        assert_eq!(l.apply_ops(&one(deploy()), big, 4).added, 0);
        // It went green (the fact cleared) and fails again two months later.
        l.reconcile_facts(
            &["deployments"],
            &[fact("deployments:production", "failed")],
            5,
        );
        l.reconcile_facts(&["deployments"], &[], 6);
        assert_eq!(
            l.apply_ops(&one(deploy()), big, 7).added,
            1,
            "a new occurrence is news"
        );

        // A resolved item does not block the same wording later either.
        let ci = || sourced("CI is failing on main", "ci", "ci:build");
        l.apply_ops(&one(ci()), big, 8);
        let ci_id = l.items.last().unwrap().id.clone();
        l.apply_ops(&one(op("resolve", &ci_id)), big, 9);
        l.learn(10);
        assert_eq!(l.apply_ops(&one(ci()), big, 11).added, 1);
    }

    #[test]
    fn a_stuck_claim_goes_back_to_open_and_a_risk_gets_into_a_full_ledger() {
        let mut l = ledger_with(&["a"]);
        let id = l.items[0].id.clone();
        l.item_mut(&id).unwrap().status = ItemStatus::Claimed; // started, never bound
        assert!(!l.tick(1000 + STUCK_AFTER_MS - 1));
        assert!(l.tick(1001 + STUCK_AFTER_MS));
        assert_eq!(l.items[0].status, ItemStatus::Open);

        // Full of next steps: a loose end has to wait, a risk gets in.
        let mut full = Ledger::default();
        let two = LedgerLimits {
            max_open: 2,
            ..LedgerLimits::default()
        };
        for (n, title) in ["Idea one", "Idea two"].iter().enumerate() {
            let mut next = add(title);
            next.kind = Some("next".into());
            full.apply_ops(&one(next), two, n as u64);
        }
        assert_eq!(full.apply_ops(&one(add("A loose end")), two, 5).added, 0);
        let mut risk = add("Critical CVE in lodash");
        risk.kind = Some("risk".into());
        assert_eq!(full.apply_ops(&one(risk), two, 6).added, 1);
        assert_eq!(full.live_count(), 2);
        assert_eq!(
            full.items[0].status,
            ItemStatus::Retired,
            "the oldest idea made room"
        );
    }

    #[test]
    fn a_reopened_item_the_user_started_still_counts_as_acted_on() {
        let mut l = ledger_with(&["a"]);
        let id = l.items[0].id.clone();
        {
            let item = l.item_mut(&id).unwrap();
            item.status = ItemStatus::Landed;
            item.dispatched = true;
            item.claimed_by = Some("s1".into());
        }
        l.apply_ops(&one(op("reopen", &id)), LedgerLimits::default(), 2000);
        assert_eq!(l.items[0].claimed_by, None);
        assert_eq!(l.items[0].response(), Response::Acted);
        // And "it's wrong" is not a vote against the whole category.
        l.dismiss(&id, DismissReason::Wrong, 2001);
        l.item_mut(&id).unwrap().dispatched = false;
        l.item_mut(&id).unwrap().claimed_harness = None;
        assert_eq!(l.items[0].response(), Response::Wrong);
        assert!(Response::Wrong.blocks_repeat(), "but this card stays away");
    }

    #[test]
    fn a_claim_the_look_made_is_not_the_developer_acting() {
        let mut l = ledger_with(&["a", "b"]);
        let (a, b) = (l.items[0].id.clone(), l.items[1].id.clone());
        // The look decides a running session already covers "a".
        let claim = DoppelOp {
            session: Some("s9".into()),
            ..op("claim", &a)
        };
        let live = ["s9".to_string()];
        l.apply_ops(
            &one(claim),
            LedgerLimits {
                live_sessions: &live,
                ..LedgerLimits::default()
            },
            10,
        );
        assert_eq!(l.items[0].response(), Response::Redundant);
        // The developer starts "b" from its card: the marker is theirs.
        l.note_prompt("s2", None, &format!("do it {}", claim_marker(&b)), 11);
        assert_eq!(l.items[1].response(), Response::Acted);
        // …and takes over "a" the same way.
        l.note_prompt("s3", None, &format!("mine {}", claim_marker(&a)), 12);
        assert_eq!(l.items[0].response(), Response::Acted);
    }

    #[test]
    fn something_left_alone_that_then_ended_was_handled_elsewhere() {
        let mut l = ledger_with(&["review PR 12"]);
        let id = l.items[0].id.clone();
        {
            let item = l.item_mut(&id).unwrap();
            item.status = ItemStatus::Ignored;
            item.sources = vec!["pull_requests:12".into()];
            item.watch = Some("pull_requests".into());
        }
        l.learn(20);
        assert_eq!(l.responses("pull_requests", 20), (0, 1));
        // The pull request was reviewed on GitHub; the fact clears.
        l.end_occurrence("pull_requests:12");
        assert_eq!(l.items[0].response(), Response::None);
        l.learn(21);
        assert_eq!(l.responses("pull_requests", 21), (0, 0));
    }

    fn know(topic: &str, text: &str) -> DoppelOp {
        DoppelOp {
            op: "know".into(),
            kind: Some(topic.into()),
            note: Some(text.into()),
            ..DoppelOp::default()
        }
    }

    fn forget(id: &str) -> DoppelOp {
        DoppelOp {
            op: "forget".into(),
            id: Some(id.into()),
            ..DoppelOp::default()
        }
    }

    const OUTSIDE: LedgerLimits<'static> = LedgerLimits {
        max_open: 5,
        observe_auto: false,
        outside_input: true,
        live_sessions: &[],
        log_targets: LogTargetRoute::Refuse,
    };

    #[test]
    fn forget_op_cannot_remove_a_probe() {
        let mut l = Ledger::default();
        l.knowledge.propose_probe(
            "p1".into(),
            "fly status -a web",
            "",
            ProbeStatus::Allowed,
            1,
        );
        let r = l.apply_ops(&one(forget("p1")), LedgerLimits::default(), 2);
        assert_eq!(l.knowledge.allowed_probes().count(), 1);
        assert_eq!((r.knowledge, r.rejected), (0, 1));
        assert!(!r.changed());
    }

    #[test]
    fn forget_op_cannot_remove_what_the_developer_added() {
        let mut l = Ledger::default();
        l.knowledge.learn(
            "f1".into(),
            "deploy",
            "On Fly.io",
            Origin::DeveloperTyped,
            1,
        );
        l.knowledge.learn(
            "f2".into(),
            "deploy",
            "Uses Postgres",
            Origin::ModelFromProject,
            1,
        );
        let ops = DoppelOps {
            ops: vec![forget("f1"), forget("f2")],
            ..DoppelOps::default()
        };
        // Not a study, a look, or a chat answer: none of them.
        let r = l.apply_ops(&ops, LedgerLimits::default(), 2);
        assert_eq!((r.knowledge, r.rejected), (1, 1));
        let ids: Vec<&str> = l.knowledge.facts.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["f1"]);
    }

    #[test]
    fn an_outside_run_may_forget_only_outside_facts() {
        let mut l = Ledger::default();
        for (id, origin) in [
            ("proj", Origin::ModelFromProject),
            ("old", Origin::Unknown),
            ("out", Origin::ModelFromOutsideText),
        ] {
            l.knowledge
                .learn(id.into(), "deploy", &format!("fact {id}"), origin, 1);
        }
        let ops = DoppelOps {
            ops: vec![forget("proj"), forget("old"), forget("out")],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(&ops, OUTSIDE, 2);
        assert_eq!((r.knowledge, r.rejected), (1, 2));
        let ids: Vec<&str> = l.knowledge.facts.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["proj", "old"]);
        // A run that read only the project may forget the older one.
        let r = l.apply_ops(&one(forget("old")), LedgerLimits::default(), 3);
        assert_eq!(r.knowledge, 1);
    }

    #[test]
    fn know_from_an_outside_run_is_marked_outside() {
        let mut l = Ledger::default();
        l.apply_ops(&one(know("state", "The importer is stuck")), OUTSIDE, 1);
        l.apply_ops(
            &one(know("history", "Worked on the importer")),
            LedgerLimits::default(),
            2,
        );
        let origins: Vec<Origin> = l.knowledge.facts.iter().map(|f| f.origin).collect();
        assert_eq!(
            origins,
            [Origin::ModelFromOutsideText, Origin::ModelFromProject]
        );
    }

    #[test]
    fn rules_carry_their_origin_and_are_redacted() {
        let key = "sk-ant-api03-abcdefghijklmnop1234";
        let mut l = Ledger::default();
        l.try_add_rule(&format!("Never print the key {key}"), None, 1)
            .unwrap();
        assert!(!l.rules[0].text.contains(key), "{}", l.rules[0].text);
        assert_eq!(l.rules[0].origin, Origin::DeveloperTyped);
        // Lessons: `learning::tests::stored_lesson_text_is_redacted`.

        // What doppel learned itself is raum's own observation.
        let mut quiet = Ledger::default();
        for n in 0..LEARN_REJECTED {
            quiet.items.push(DoppelItem {
                id: format!("i{n}"),
                watch: Some(crate::doppel::WATCH_ISSUES.into()),
                status: ItemStatus::Dismissed,
                updated_at_ms: 10,
                ..DoppelItem::default()
            });
        }
        let learned = quiet.learn(20);
        assert_eq!(learned.len(), 1);
        assert_eq!(learned[0].origin, Origin::ObservedByCode);
    }

    #[test]
    fn a_merged_fix_pull_request_is_what_closes_a_dispatched_item() {
        let mut l = ledger_with(&["fix the lockfile", "other"]);
        let id = l.items[0].id.clone();
        l.items[0].dispatched = true;
        l.items[0].status = ItemStatus::Claimed;
        assert!(l.awaits_fix_pr());
        let pr = |state: &str, checks: &str| FixPr {
            number: 412,
            url: "https://example.test/pr/412".into(),
            state: state.into(),
            checks: checks.into(),
            ..FixPr::default()
        };
        let seen = |l: &mut Ledger, pr: FixPr, at| {
            l.note_fix_prs(&[(format!("doppel/fix-the-lockfile-{id}"), pr)], at)
        };
        assert_eq!(
            seen(&mut l, pr("open", "pending"), 10),
            vec![(id.clone(), FixPrEvent::Opened)]
        );
        assert!(
            seen(&mut l, pr("open", "pending"), 11).is_empty(),
            "nothing new"
        );
        assert_eq!(
            seen(&mut l, pr("open", "red"), 12),
            vec![(id.clone(), FixPrEvent::ChecksFailed)]
        );
        assert_eq!(
            seen(&mut l, pr("open", "green"), 13),
            vec![(id.clone(), FixPrEvent::ChecksPassed)]
        );
        assert_eq!(
            l.items[0].status,
            ItemStatus::Claimed,
            "green is not merged"
        );
        assert_eq!(
            seen(&mut l, pr("merged", "green"), 14),
            vec![(id.clone(), FixPrEvent::Merged)]
        );
        assert_eq!(l.items[0].status, ItemStatus::Done);
        assert_eq!(l.items[0].response(), Response::Acted);
        assert!(!l.awaits_fix_pr(), "nothing left to look up");
        // A branch of an item doppel did not start is nobody's business.
        let other = l.items[1].id.clone();
        assert!(
            l.note_fix_prs(&[(format!("doppel/x-{other}"), pr("open", "none"))], 15)
                .is_empty()
        );
    }

    #[test]
    fn a_fix_pull_request_closed_unmerged_reopens_the_item() {
        let mut l = ledger_with(&["fix it"]);
        let id = l.items[0].id.clone();
        l.items[0].dispatched = true;
        l.items[0].status = ItemStatus::Landed;
        let pr = FixPr {
            number: 7,
            state: "closed".into(),
            ..FixPr::default()
        };
        let events = l.note_fix_prs(&[(format!("doppel/{id}"), pr)], 5);
        assert_eq!(events, vec![(id, FixPrEvent::Closed)]);
        assert_eq!(l.items[0].status, ItemStatus::Open);
    }

    #[test]
    fn a_fix_pull_request_is_found_by_the_branch_it_was_started_on() {
        let mut l = ledger_with(&["fix it", "other"]);
        let id = l.items[0].id.clone();
        l.items[0].dispatched = true;
        l.items[0].status = ItemStatus::Claimed;
        // A branch prefix and an attempt suffix: only the recorded branch
        // can tell which item it belongs to.
        l.items[0].fix_branch = Some(format!("ada/doppel/fix-it-{id}-00ff"));
        let pr = FixPr {
            number: 9,
            state: "open".into(),
            ..FixPr::default()
        };
        let events = l.note_fix_prs(&[(format!("ada/doppel/fix-it-{id}-00ff"), pr.clone())], 5);
        assert_eq!(events, vec![(id.clone(), FixPrEvent::Opened)]);
        let old_attempt = FixPr {
            number: 8,
            state: "closed".into(),
            ..pr.clone()
        };
        assert!(
            l.note_fix_prs(&[(format!("doppel/fix-it-old-{id}"), old_attempt)], 6)
                .is_empty()
        );
        assert_eq!(l.items[0].pr.as_ref(), Some(&pr));
        assert_eq!(l.items[0].status, ItemStatus::Claimed);
        // Another branch with the same id elsewhere in it is not this one.
        l.items[1].dispatched = true;
        let other = l.items[1].id.clone();
        assert!(
            l.note_fix_prs(&[(format!("ada/doppel/{other}-x"), pr)], 6)
                .is_empty()
        );
    }

    #[test]
    fn closing_times_are_stamped_once_and_cleared_on_reopen() {
        let mut l = ledger_with(&["a", "b"]);
        let (a, b) = (l.items[0].id.clone(), l.items[1].id.clone());
        assert!(!l.stamp_closures(), "nothing closed yet");
        assert_eq!(l.items[0].closed_at(), None);
        l.dismiss(&a, DismissReason::NotWanted, 50);
        assert!(l.stamp_closures());
        assert_eq!(l.items[0].closed_at_ms, 50);
        // A later touch of a closed item does not move its closing time.
        l.items[0].updated_at_ms = 70;
        assert!(!l.stamp_closures());
        assert_eq!(l.items[0].closed_at(), Some(50));
        // Reopened: live again, no closing time; closed again: new time.
        l.restore(&a, 80);
        assert!(l.stamp_closures());
        assert_eq!(l.items[0].closed_at_ms, 0);
        l.dismiss(&a, DismissReason::Wrong, 90);
        l.stamp_closures();
        assert_eq!(l.items[0].closed_at(), Some(90));
        // Closed before closing times were recorded: its last update.
        l.items[1].status = ItemStatus::Retired;
        l.items[1].updated_at_ms = 33;
        assert_eq!(l.items[1].closed_at(), Some(33));
        l.stamp_closures();
        assert_eq!(l.item_mut(&b).map(|i| i.closed_at_ms), Some(33));
    }

    #[test]
    fn merged_pull_requests_are_remembered_once_and_capped() {
        let mut l = Ledger::default();
        assert!(l.note_merged(1, "u/1", "bump a", 10));
        assert!(!l.note_merged(1, "u/1", "bump a", 11), "same PR twice");
        for n in 2..=(MAX_MERGED_KEPT as u64 + 5) {
            l.note_merged(n, &format!("u/{n}"), "bump", 10 + n);
        }
        assert_eq!(l.merged.len(), MAX_MERGED_KEPT);
        assert_eq!(
            l.merged.last().map(|m| m.number),
            Some(MAX_MERGED_KEPT as u64 + 5)
        );
    }

    #[test]
    fn a_merge_line_offers_undo_until_each_merge_on_it_is_reverted() {
        let mut l = Ledger::default();
        l.note_merged(1, "u/1", "bump a", 10);
        l.note_merged(2, "u/2", "bump b", 10);
        l.note_merged_fix(3, "u/3", "fix c", 10);
        assert!(l.note_merge_line(&[1, 2], 40));
        assert!(!l.note_merge_line(&[1], 41), "a merge is told once");
        assert_eq!(l.updates_merged_since(10), 2);
        assert_eq!(l.fixes_merged_since(10), 1);
        let undo = |l: &Ledger| {
            l.undoable_on_line(40)
                .iter()
                .map(|m| m.number)
                .collect::<Vec<_>>()
        };
        assert_eq!(undo(&l), vec![1, 2]);
        let pr = |state| RevertPr {
            number: 9,
            url: "u/9".into(),
            head_sha: "abc".into(),
            state,
        };
        let opened = Revert {
            at_ms: 50,
            pr: Some(pr(RevertState::Open)),
        };
        assert!(l.note_reverted(1, "u/1", opened.clone()));
        assert!(!l.note_reverted(1, "u/1", opened), "reverted once");
        assert!(
            !l.note_reverted(4, "u/4", Revert::default()),
            "not doppel's"
        );
        assert_eq!(undo(&l), vec![2]);
        assert!(l.note_revert_state(1, "u/1", RevertState::Merged));
        assert!(!l.note_revert_state(1, "u/1", RevertState::Merged));
        assert!(
            !l.note_revert_state(2, "u/2", RevertState::Merged),
            "no revert PR"
        );
        // Seen on the default branch: no pull request of doppel's.
        assert!(l.note_reverted(
            2,
            "u/2",
            Revert {
                at_ms: 60,
                pr: None
            }
        ));
        assert!(undo(&l).is_empty());
    }

    #[test]
    fn evidence_pointers_are_told_from_quotes_urls_and_ids() {
        let path = |e: &str| evidence_path(e);
        assert_eq!(path("src/app.rs:42"), Some(("src/app.rs".into(), Some(42))));
        assert_eq!(
            path("`./docs/doppel.md`"),
            Some(("docs/doppel.md".into(), None))
        );
        assert_eq!(
            path("Cargo.toml:7-12 pins tokio"),
            Some(("Cargo.toml".into(), Some(7)))
        );
        assert_eq!(path("crates/core:3"), Some(("crates/core".into(), Some(3))));
        for not_a_path in [
            "https://github.com/o/r/pull/3",
            "GHSA-xxxx-yyyy-zzzz",
            "\"did not run the migration tests\"",
            "a1b2c3d",
            "owner/repo",
            "security_alerts:42",
        ] {
            assert_eq!(path(not_a_path), None, "{not_a_path}");
        }
    }

    #[test]
    fn made_up_file_evidence_drops_the_add() {
        let add = |title: &str, evidence: &[&str]| DoppelOp {
            op: "add".into(),
            title: Some(title.into()),
            evidence: Some(evidence.iter().map(ToString::to_string).collect()),
            ..DoppelOp::default()
        };
        let mut ops = DoppelOps {
            reply: None,
            ops: vec![
                add("real", &["src/real.rs:10", "src/gone.rs:3"]),
                add("invented", &["src/gone.rs:3", "lib/also_gone.ts"]),
                add("past the end", &["src/real.rs:500"]),
                add("quoted", &["\"skipped the tests\""]),
                op("resolve", "x"),
            ],
        };
        let lines = |p: &str| (p == "src/real.rs").then_some(40);
        assert_eq!(verify_evidence(&mut ops, lines), 2);
        let titles: Vec<_> = ops.ops.iter().filter_map(|o| o.title.as_deref()).collect();
        assert_eq!(titles, vec!["real", "quoted"]);
        assert_eq!(
            ops.ops[0].evidence.as_deref(),
            Some(&["src/real.rs:10".to_string()][..])
        );
        assert_eq!(ops.ops.len(), 3, "other ops are untouched");
    }

    #[test]
    fn a_full_ledger_never_swallows_a_risk_and_a_risk_never_ages_out() {
        let add = |title: &str, kind: &str| DoppelOp {
            op: "add".into(),
            title: Some(title.into()),
            why: Some("because".into()),
            kind: Some(kind.into()),
            evidence: Some(vec!["\"quote\"".into()]),
            ..DoppelOp::default()
        };
        let two = LedgerLimits {
            max_open: 2,
            ..LedgerLimits::default()
        };
        let mut l = Ledger::default();
        l.apply_ops(&one(add("loose end", "loose_end")), two, 1);
        l.apply_ops(&one(add("a gap", "gap")), two, 2);
        // Full, no next step to evict: the risk takes the gap's place.
        let r = l.apply_ops(&one(add("CVE in tokio", "risk")), two, 3);
        assert_eq!(r.added, 1);
        let status = |l: &Ledger, t: &str| l.items.iter().find(|i| i.title == t).unwrap().status;
        assert_eq!(status(&l, "a gap"), ItemStatus::Retired);
        assert_eq!(status(&l, "loose end"), ItemStatus::Open);
        // A duplicate risk evicts nothing.
        let r = l.apply_ops(&one(add("CVE in tokio", "risk")), two, 4);
        assert_eq!(r.added, 0);
        assert_eq!(status(&l, "loose end"), ItemStatus::Open);
        // All risks: the next one goes on top of the cap.
        l.apply_ops(&one(add("failing deploy", "risk")), two, 5);
        assert_eq!(status(&l, "loose end"), ItemStatus::Retired);
        let r = l.apply_ops(&one(add("leaked key", "risk")), two, 6);
        assert_eq!((r.added, l.live_count()), (1, 3));
        // …and none of them is written off by time.
        assert!(!l.tick(6 + ITEM_TTL_MS * 3));
        assert_eq!(l.live_count(), 3);
    }

    #[test]
    fn muting_ideas_also_covers_next_steps_read_off_sessions() {
        let mut l = Ledger::default();
        l.add_rule("no more ideas", Some("ideas"), 1);
        let next = DoppelOp {
            op: "add".into(),
            title: Some("Refactor the store".into()),
            why: Some("it is large".into()),
            kind: Some("next".into()),
            evidence: Some(vec!["\"later\"".into()]),
            ..DoppelOp::default()
        };
        assert_eq!(
            l.apply_ops(&one(next.clone()), LedgerLimits::default(), 2)
                .added,
            0
        );
        let risk = DoppelOp {
            kind: Some("risk".into()),
            ..next
        };
        assert_eq!(l.apply_ops(&one(risk), LedgerLimits::default(), 3).added, 1);
    }

    #[test]
    fn only_cards_that_were_on_screen_count_as_seen() {
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let mut l = ledger_with(&["above the fold", "below the fold"]);
        let top = l.items[0].id.clone();
        l.mark_seen(DAY, Some(std::slice::from_ref(&top)));
        assert_eq!((l.items[0].seen_days, l.items[1].seen_days), (1, 0));
        assert_eq!(l.seen_at_ms, DAY);
    }

    #[test]
    fn a_mute_doppel_taught_itself_is_tried_again_after_a_month() {
        let mut l = Ledger::default();
        let learned = Rule {
            id: "r1".into(),
            text: "Stopped raising ideas".into(),
            watch: Some("ideas".into()),
            created_at_ms: 1000,
            learned: true,
            origin: Origin::ObservedByCode,
        };
        let chosen = Rule {
            id: "r2".into(),
            watch: Some("issues".into()),
            learned: false,
            ..learned.clone()
        };
        l.rules = vec![learned, chosen];
        assert!(!l.tick(1000 + LEARNED_MUTE_MS));
        assert!(l.tick(1001 + LEARNED_MUTE_MS));
        assert!(!l.is_muted("ideas"), "on probation again");
        assert!(l.is_muted("issues"), "the developer's own mute stays");
        assert_eq!(l.learn_since.get("ideas"), Some(&(1001 + LEARNED_MUTE_MS)));
    }

    #[test]
    fn three_unanswered_reports_teach_it_to_stop_and_it_says_so() {
        let mut l = Ledger::default();
        let big = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        for (n, title) in ["Idea one", "Idea two", "Idea three"].iter().enumerate() {
            l.apply_ops(
                &one(sourced(title, "ideas", &format!("ideas:{n}"))),
                big,
                n as u64,
            );
        }
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        l.dismiss(&ids[0], DismissReason::NotWanted, 10);
        l.dismiss(&ids[1], DismissReason::NotWanted, 11);
        assert!(l.learn(12).is_empty(), "two is not a pattern yet");
        l.dismiss(&ids[2], DismissReason::NotWanted, 13);
        let learned = l.learn(14);
        assert_eq!(learned.len(), 1);
        assert!(learned[0].learned);
        assert_eq!(learned[0].watch.as_deref(), Some("ideas"));
        assert!(
            learned[0]
                .text
                .starts_with("Stopped raising improvement ideas: the last 3")
        );
        assert!(l.is_muted("ideas"));
        // Learning once is enough.
        assert!(l.learn(15).is_empty());
        // And other categories are untouched.
        assert!(!l.is_muted("sessions"));
    }

    #[test]
    fn security_and_operations_are_never_muted_by_learning_or_written_off() {
        let mut l = Ledger::default();
        let big = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        for watch in [
            "security_alerts",
            "ci",
            "deployments",
            "operations",
            "audit",
        ] {
            for n in 0..4 {
                let mut op = sourced(&format!("{watch} {n}"), watch, &format!("{watch}:{n}"));
                op.kind = Some("risk".into());
                l.apply_ops(&one(op), big, n);
            }
        }
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        for id in &ids[..18] {
            l.dismiss(id, DismissReason::NotWanted, 10);
        }
        assert!(l.learn(11).is_empty(), "nothing risk-related is auto-muted");
        assert!(!l.is_muted("security_alerts") && !l.is_muted("ci"));
        // The two risks still open are not written off as ignored either.
        l.seen_at_ms = 12;
        assert!(!l.tick(13 + IGNORE_AFTER_MS));
        assert_eq!(l.live_count(), 2);
    }

    #[test]
    fn acting_on_a_category_keeps_it_alive() {
        let mut l = Ledger::default();
        let big = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        for n in 0..4 {
            l.apply_ops(
                &one(sourced(
                    &format!("Alert {n}"),
                    "security_alerts",
                    &format!("security_alerts:{n}"),
                )),
                big,
                n,
            );
        }
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        // One was picked up by a session; three dismissed.
        l.note_prompt("s1", None, &claim_marker(&ids[0]), 10);
        for id in &ids[1..] {
            l.dismiss(id, DismissReason::NotWanted, 11);
        }
        assert!(l.learn(12).is_empty());
        assert_eq!(l.responses("security_alerts", 12), (1, 3));
        assert!(!l.is_muted("security_alerts"));
    }

    #[test]
    fn removing_a_learned_instruction_resets_what_was_learned() {
        let mut l = Ledger::default();
        let big = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        for n in 0..3 {
            l.apply_ops(
                &one(sourced(
                    &format!("Idea {n}"),
                    "ideas",
                    &format!("ideas:{n}"),
                )),
                big,
                n,
            );
        }
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        for id in &ids {
            l.dismiss(id, DismissReason::NotWanted, 10);
        }
        let rule = l.learn(11).remove(0);
        assert!(l.remove_rule(&rule.id, 20));
        assert!(!l.is_muted("ideas"));
        assert!(l.learn(21).is_empty(), "the old rejections no longer count");
        assert_eq!(l.responses("ideas", 21), (0, 0));
    }

    /// A ledger where doppel stopped raising `issues` by itself at 11:
    /// three of its reports (`issues:1..3`, still reported) turned down.
    fn learned_issues_mute() -> (Ledger, Rule) {
        let mut l = Ledger::default();
        let big = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        let facts: Vec<Fact> = (1..=3)
            .map(|n| fact(&format!("issues:{n}"), &format!("Issue {n}")))
            .chain([fact("ci:build", "red")])
            .collect();
        l.reconcile_facts(&["issues", "ci"], &facts, 1);
        for n in 1..=3 {
            l.apply_ops(
                &one(sourced(
                    &format!("Issue {n}"),
                    "issues",
                    &format!("issues:{n}"),
                )),
                big,
                n,
            );
        }
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        for id in &ids {
            assert!(l.dismiss(id, DismissReason::NotWanted, 10));
        }
        let learned = l.learn(11);
        assert_eq!(learned.len(), 1);
        assert_eq!(learned[0].watch.as_deref(), Some("issues"));
        (l, learned[0].clone())
    }

    #[test]
    fn a_learned_mute_is_not_switched_off() {
        let (mut l, _) = learned_issues_mute();
        assert!(l.is_muted("issues"));
        assert!(!l.switched_off("issues"), "doppel's conclusion, not theirs");
        l.add_rule("no more CI", Some("ci"), 12).unwrap();
        assert!(l.is_muted("ci") && l.switched_off("ci"));
        // The developer saying it too makes it theirs.
        l.add_rule("no issues either", Some("issues"), 13).unwrap();
        assert!(l.switched_off("issues"));
        assert!(!l.is_muted("deployments") && !l.switched_off("deployments"));
    }

    #[test]
    fn acting_on_a_report_in_a_learned_category_brings_it_back() {
        let (mut l, rule) = learned_issues_mute();
        // Acted on before the mute: nothing to end.
        assert!(l.unlearn(12).is_empty());
        // A card in that category, raised before the mute, the developer
        // then acts on.
        l.items.push(DoppelItem {
            id: "iss004".into(),
            title: "Issue 4".into(),
            watch: Some("issues".into()),
            sources: vec!["issues:4".into()],
            created_at_ms: 20,
            updated_at_ms: 20,
            ..DoppelItem::default()
        });
        let id = "iss004".to_string();
        assert!(l.dismiss(&id, DismissReason::AlreadyDone, 30));
        assert!(l.learn(31).is_empty());
        let dropped = l.unlearn(32);
        assert_eq!(dropped, vec![rule]);
        assert!(!l.is_muted("issues"));
        // Only what happens from now on counts towards learning it again.
        assert_eq!(l.responses("issues", 33), (0, 0));
        assert!(l.unlearn(34).is_empty());

        // A developer's own mute is never ended by it.
        l.add_rule("no issues", Some("issues"), 40).unwrap();
        l.memory.push(Reported {
            id: "later1".into(),
            title: "Issue 6".into(),
            category: "issues".into(),
            sources: Vec::new(),
            response: Response::Acted,
            at_ms: 45,
            outside: None,
        });
        assert!(l.unlearn(46).is_empty());
        assert!(l.switched_off("issues"));
    }

    #[test]
    fn removing_a_learned_mute_has_its_reports_judged_afresh() {
        let (mut l, rule) = learned_issues_mute();
        assert!(l.facts.contains_key("issues:1"));
        assert!(l.remove_rule(&rule.id, 20));
        // What the watch still reports is forgotten, other watches are not.
        assert!(!l.facts.keys().any(|k| k.starts_with("issues:")));
        assert!(l.facts.contains_key("ci:build"));
        // The next heartbeat reports it as new, so a look judges it.
        let (fresh, cleared) = l.reconcile_facts(
            &["issues"],
            &[fact("issues:1", "Issue 1"), fact("issues:2", "Issue 2")],
            21,
        );
        assert_eq!(fresh.len(), 2);
        assert!(cleared.is_empty());
        // What the developer turned down stays turned down.
        let r = l.apply_ops(
            &one(sourced("Issue 1, again", "issues", "issues:1")),
            LedgerLimits {
                max_open: 50,
                ..LedgerLimits::default()
            },
            22,
        );
        assert_eq!(r.outcomes[0].result, Err(Refusal::TurnedDown));

        // A developer's own instruction leaves the facts alone.
        let id = l.add_rule("no more CI", Some("ci"), 23).unwrap();
        assert!(l.remove_rule(&id, 24));
        assert!(l.facts.contains_key("ci:build"));
    }

    #[test]
    fn no_run_adds_past_a_mute_but_a_requested_card_is_never_muted() {
        let (mut l, _) = learned_issues_mute();
        l.add_rule("no more CI", Some("ci"), 12).unwrap();
        let look = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        let issue = || sourced("Issue 9 needs a test", "issues", "issues:9");
        let ci = || sourced("The build is red", "ci", "ci:build");
        assert_eq!(
            l.apply_ops(&one(issue()), look, 13).outcomes[0].result,
            Err(Refusal::SwitchedOff)
        );
        assert_eq!(
            l.apply_ops(&one(ci()), look, 14).outcomes[0].result,
            Err(Refusal::SwitchedOff)
        );
        // What the developer asks for in the chat is theirs: no mute
        // matches it, learned or set by them.
        let id = l
            .add_requested(
                RequestedTask {
                    title: "Issue 9 needs a test",
                    why: "You asked for this in the chat.",
                    prompt: "Add a test for issue 9",
                    message_seq: 7,
                },
                15,
            )
            .unwrap();
        let card = l.items.iter().find(|i| i.id == id).unwrap();
        assert_eq!(card.watch, None);
        assert!(l.is_muted("issues"), "the mute itself stays");
    }

    const HOUR: u64 = 60 * 60 * 1000;
    const DAY: u64 = 24 * HOUR;

    #[test]
    fn a_failed_reflection_is_retried_in_hours_not_days() {
        use crate::doppel::learning::reflection_due;
        let mut l = Ledger::default();
        // Five things the developer did, a day after the last reflection.
        let now = 2 * DAY + 1;
        assert!(reflection_due(&l, 5, false, false, now));
        l.finish_reflection(false, now);
        assert_eq!(l.last_reflect_ms, 0, "not thought over");
        assert!(!reflection_due(&l, 5, false, false, now + HOUR));
        assert!(!reflection_due(&l, 5, true, false, now + RETRY_MS - 1));
        assert!(reflection_due(&l, 5, false, false, now + RETRY_MS));
    }

    #[test]
    fn a_successful_reflection_moves_the_clock() {
        use crate::doppel::learning::reflection_due;
        let mut l = Ledger::default();
        let now = 2 * DAY + 1;
        l.finish_reflection(false, now);
        l.finish_reflection(true, now + RETRY_MS);
        assert_eq!(l.last_reflect_ms, now + RETRY_MS);
        assert_eq!(l.reflect_retry_at_ms, 0);
        // What it thought over is behind it: nothing new, not due again.
        assert!(!reflection_due(
            &l,
            0,
            false,
            false,
            now + RETRY_MS + 30 * DAY
        ));
        // New things are, after the usual gap.
        assert!(!reflection_due(
            &l,
            5,
            false,
            false,
            now + RETRY_MS + 2 * HOUR
        ));
        assert!(reflection_due(
            &l,
            5,
            false,
            false,
            now + RETRY_MS + DAY + 1
        ));
    }

    #[test]
    fn already_done_and_investigated_items_count_as_acted_on() {
        let mut l = ledger_with(&["a", "b", "c"]);
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        l.dismiss(&ids[0], DismissReason::AlreadyDone, 2000);
        l.set_research(&ids[1], "report", Origin::ModelFromProject, 2000);
        l.item_mut(&ids[1]).unwrap().research_requested = true;
        l.learn(2001);
        assert_eq!(l.responses("sessions", 2001), (2, 0));
    }

    #[test]
    fn every_op_leaves_an_outcome() {
        let mut l = ledger_with(&["Fix the parser"]);
        // After the first overview, where a look may propose a check.
        l.understanding.overview.shown_ms = 1;
        let card = l.items[0].id.clone();
        let rule_id = l.add_rule("Be brief", None, 1).unwrap();
        let ops = DoppelOps {
            ops: vec![
                add("Cover the retry path"),
                DoppelOp {
                    mode: Some("research".into()),
                    ..op("escalate", &card)
                },
                DoppelOp {
                    // Recent work: after the overview the model holds how
                    // it runs.
                    kind: Some("history".into()),
                    note: Some("Moved the app to Fly.io".into()),
                    ..DoppelOp::default()
                }
                .with_op("know"),
                DoppelOp {
                    prompt: Some("fly status -a raum-web".into()),
                    note: Some("is it up".into()),
                    ..DoppelOp::default()
                }
                .with_op("probe"),
                DoppelOp {
                    prompt: Some("fly deploy".into()),
                    ..DoppelOp::default()
                }
                .with_op("probe"),
                DoppelOp {
                    note: Some("Leave the docs alone".into()),
                    ..DoppelOp::default()
                }
                .with_op("rule"),
                op("unrule", &rule_id),
                op("unrule", "nope00"),
                op("claim", &card),
                DoppelOp {
                    session: Some("live".into()),
                    ..op("claim", &card)
                },
                op("reopen", &card),
                op("resolve", "nope00"),
                op("retire", &card),
                op("forget", "nope00"),
                op("lesson", "l1"),
                op("unlesson", "l1"),
                op("dance", "x"),
                DoppelOp::default().with_op(" Add "),
            ],
            ..DoppelOps::default()
        };
        let limits = LedgerLimits {
            max_open: 50,
            live_sessions: &["live".to_string()],
            ..LedgerLimits::default()
        };
        let r = l.apply_ops(&ops, limits, 10);
        assert_eq!(r.outcomes.len(), ops.ops.len());
        let indexes: Vec<usize> = r.outcomes.iter().map(|o| o.index).collect();
        assert_eq!(indexes, (0..ops.ops.len()).collect::<Vec<_>>());
        let results: Vec<(&str, Result<(), Refusal>)> = r
            .outcomes
            .iter()
            .map(|o| (o.op.as_str(), o.result.as_ref().map(|_| ()).map_err(|e| *e)))
            .collect();
        assert_eq!(
            results,
            vec![
                ("add", Ok(())),
                ("escalate", Ok(())),
                ("know", Ok(())),
                ("probe", Ok(())),
                ("probe", Err(Refusal::Invalid)),
                ("rule", Err(Refusal::NotHere)),
                ("unrule", Err(Refusal::NotHere)),
                ("unrule", Err(Refusal::NotHere)),
                ("claim", Err(Refusal::Invalid)),
                ("claim", Ok(())),
                ("reopen", Err(Refusal::WrongState)),
                ("resolve", Err(Refusal::NotFound)),
                ("retire", Ok(())),
                ("forget", Err(Refusal::NotFound)),
                ("lesson", Err(Refusal::NotHere)),
                ("unlesson", Err(Refusal::NotHere)),
                ("dance", Err(Refusal::Invalid)),
                ("add", Err(Refusal::Invalid)),
            ]
        );
        // The ids are what each op applied to.
        assert_eq!(r.outcomes[0].result.as_deref(), Ok(r.added_ids[0].as_str()));
        assert_eq!(r.outcomes[1].result.as_deref(), Ok(card.as_str()));
        // No run's ops add or drop an instruction.
        assert!(l.rules.iter().any(|r| r.id == rule_id));
        assert!(!l.rules.iter().any(|r| r.text == "Leave the docs alone"));
        assert_eq!(
            r.rejected as usize,
            r.outcomes.iter().filter(|o| o.result.is_err()).count()
        );
        // Nor with the default limits.
        let r = l.apply_ops(&one(op("rule", "x")), LedgerLimits::default(), 11);
        assert_eq!(r.outcomes[0].result, Err(Refusal::NotHere));
    }

    #[test]
    fn model_topic_know_is_refused_for_every_caller() {
        let know = |topic: &str, note: &str| {
            DoppelOp {
                kind: Some(topic.into()),
                note: Some(note.into()),
                ..DoppelOp::default()
            }
            .with_op("know")
        };
        let ops = DoppelOps {
            ops: vec![
                know("deploy", "Runs on Fly.io"),
                know(" Stack ", "Rust and Solid"),
                know("URL", "https://shop.example"),
                know("history", "Worked on the importer"),
                know("state", "The parser is half done"),
                know("note", "Prefers short reports"),
            ],
            ..DoppelOps::default()
        };
        let look = LedgerLimits::default();
        let chat = LedgerLimits {
            observe_auto: true,
            ..LedgerLimits::default()
        };
        let scout = LedgerLimits {
            outside_input: true,
            ..LedgerLimits::default()
        };
        let results = |l: &mut Ledger, limits| {
            l.apply_ops(&ops, limits, 10)
                .outcomes
                .iter()
                .map(|o| o.result.as_ref().map(|_| ()).map_err(|e| *e))
                .collect::<Vec<_>>()
        };
        for (limits, shown_ms) in [look, chat, scout]
            .into_iter()
            .flat_map(|limits| [(limits, 0), (limits, 5)])
        {
            // What the project is and how it runs is the model's, before
            // its overview too.
            let mut l = Ledger::default();
            l.understanding.overview.shown_ms = shown_ms;
            assert_eq!(
                results(&mut l, limits),
                vec![
                    Err(Refusal::NotHere),
                    Err(Refusal::NotHere),
                    Err(Refusal::NotHere),
                    Ok(()),
                    Ok(()),
                    Ok(()),
                ]
            );
            let topics: Vec<&str> = l.knowledge.facts.iter().map(|f| f.topic.as_str()).collect();
            assert_eq!(topics, ["history", "state", "note"]);
        }
    }

    #[test]
    fn a_refused_add_says_why() {
        let limits = LedgerLimits {
            max_open: 50,
            ..LedgerLimits::default()
        };
        let refusal = |l: &mut Ledger, op: DoppelOp, max_open: usize| {
            let limits = LedgerLimits { max_open, ..limits };
            l.apply_ops(&one(op), limits, 100).outcomes[0]
                .result
                .clone()
        };
        // Duplicate: the same title is on the ledger.
        let mut l = ledger_with(&["Fix the parser"]);
        assert_eq!(
            refusal(&mut l, add("fix the PARSER."), 50),
            Err(Refusal::Duplicate)
        );
        // Turned down before.
        let id = l.items[0].id.clone();
        assert!(l.dismiss(&id, DismissReason::NotWanted, 5));
        assert_eq!(
            refusal(&mut l, add("Fix the parser"), 50),
            Err(Refusal::TurnedDown)
        );
        // Switched off: a watch muted by an instruction.
        l.add_rule("no more CI", Some("ci"), 6).unwrap();
        let ci = DoppelOp {
            watch: Some("ci".into()),
            ..add("Red build on main")
        };
        assert_eq!(refusal(&mut l, ci, 50), Err(Refusal::SwitchedOff));
        // Full: no room for anything but a risk.
        let mut full = ledger_with(&["one", "two"]);
        assert_eq!(refusal(&mut full, add("three"), 2), Err(Refusal::Full));
        // No evidence.
        let mut bare = add("Write docs");
        bare.evidence = Some(vec!["  ".into()]);
        assert_eq!(refusal(&mut l, bare, 50), Err(Refusal::NoEvidence));
        let mut no_why = add("Write more docs");
        no_why.why = None;
        assert_eq!(refusal(&mut l, no_why, 50), Err(Refusal::NoEvidence));
        // A source the user turned down is a refusal by source, too.
        let mut sourced_l = Ledger::default();
        let first = sourced("Alert", "security_alerts", "security_alerts:1");
        sourced_l.apply_ops(&one(first.clone()), limits, 1);
        assert_eq!(
            refusal(
                &mut sourced_l,
                sourced("Alert again", "security_alerts", "security_alerts:1"),
                50
            ),
            Err(Refusal::Duplicate)
        );
        let sid = sourced_l.items[0].id.clone();
        assert!(sourced_l.dismiss(&sid, DismissReason::Wrong, 2));
        assert_eq!(
            refusal(
                &mut sourced_l,
                sourced("Alert, reworded", "security_alerts", "security_alerts:1"),
                50
            ),
            Err(Refusal::TurnedDown)
        );
    }

    #[test]
    fn doppel_learns_facts_and_proposes_only_safe_probes() {
        let mut l = Ledger::default();
        // After the first overview, where a look may propose a check.
        l.understanding.overview.shown_ms = 1;
        let know = DoppelOp {
            op: "know".into(),
            // Recent work: after the overview the model holds how it runs.
            kind: Some("history".into()),
            note: Some("Moved the app to Fly.io as raum-web".into()),
            ..DoppelOp::default()
        };
        let probe = |command: &str| DoppelOp {
            op: "probe".into(),
            prompt: Some(command.into()),
            note: Some("is the app healthy".into()),
            ..DoppelOp::default()
        };
        let ops = DoppelOps {
            ops: vec![
                know.clone(),
                know,
                probe("fly status -a raum-web"),
                probe("fly deploy"),
            ],
            ..DoppelOps::default()
        };
        let r = l.apply_ops(&ops, LedgerLimits::default(), 1);
        assert_eq!((r.knowledge, r.rejected), (2, 2));
        assert!(r.changed());
        assert_eq!(l.knowledge.facts.len(), 1);
        assert_eq!(l.knowledge.probes[0].status, ProbeStatus::Proposed);

        // With "observe on its own" a new probe starts out allowed.
        let auto = LedgerLimits {
            observe_auto: true,
            ..LedgerLimits::default()
        };
        l.apply_ops(&one(probe("kubectl get pods -n prod")), auto, 2);
        assert_eq!(l.knowledge.allowed_probes().count(), 1);

        let fact = l.knowledge.facts[0].id.clone();
        let r = l.apply_ops(&one(op("forget", &fact)), LedgerLimits::default(), 3);
        assert_eq!(r.knowledge, 1);
        assert!(l.knowledge.facts.is_empty());
    }

    #[test]
    fn run_history_outlives_the_window_the_daily_cap_counts() {
        let mut l = Ledger::default();
        let hour = 60 * 60 * 1000;
        // 100 looks in one day: every one must still be countable.
        for n in 0..100u64 {
            l.record_run(RunRecord {
                at_ms: 100 * hour + n * 60_000,
                ..RunRecord::default()
            });
        }
        assert_eq!(l.runs_since(100 * hour), 100);
        // Three days later the old ones are gone.
        l.record_run(RunRecord {
            at_ms: 172 * hour,
            ..RunRecord::default()
        });
        assert_eq!(l.runs.len(), 1);
    }

    #[test]
    fn only_research_the_user_asked_for_counts_as_acting() {
        let mut l = ledger_with(&["a", "b"]);
        let ids: Vec<String> = l.items.iter().map(|i| i.id.clone()).collect();
        // doppel investigated "a" on its own; the user asked for "b".
        l.set_research(&ids[0], "report", Origin::ModelFromProject, 2000);
        l.set_research(&ids[1], "report", Origin::ModelFromProject, 2000);
        l.item_mut(&ids[1]).unwrap().research_requested = true;
        l.learn(2001);
        assert_eq!(l.responses("sessions", 2001), (1, 0));
    }

    #[test]
    fn unseen_counts_open_items_newer_than_the_last_visit() {
        let mut l = ledger_with(&["a", "b"]);
        assert_eq!(l.unseen_count(), 2);
        l.seen_at_ms = 1000;
        assert_eq!(l.unseen_count(), 1);
        l.seen_at_ms = 5000;
        assert_eq!(l.unseen_count(), 0);
    }

    #[test]
    fn marker_ids_ignores_malformed_markers() {
        assert_eq!(
            marker_ids("x doppel:ab12cd y doppel:AB12CF"),
            vec!["ab12cd", "ab12cf"]
        );
        assert!(marker_ids("doppel:abc doppel:zzzzzz doppel:").is_empty());
    }

    #[test]
    fn clip_never_splits_chars() {
        assert_eq!(clip("äöüß", 3), "äö…");
        assert_eq!(clip("  ok  ", 10), "ok");
    }

    fn resolve(id: &str, note: Option<&str>) -> DoppelOps {
        one(DoppelOp {
            op: "resolve".into(),
            id: Some(id.into()),
            note: note.map(Into::into),
            ..DoppelOp::default()
        })
    }

    fn outcome(l: &mut Ledger, ops: &DoppelOps) -> Result<String, Refusal> {
        l.apply_ops(ops, LedgerLimits::default(), 5).outcomes[0]
            .result
            .clone()
    }

    #[test]
    fn resolve_needs_a_check_and_a_report_that_is_over() {
        let mut l = ledger_with(&["Fix the red build"]);
        let id = l.items[0].id.clone();
        l.item_mut(&id).unwrap().sources = vec!["ci:build".into(), "issues:open".into()];
        l.facts.insert("ci:build".into(), FactState::default());
        // An aggregate never clears, so it never holds an item open.
        l.facts.insert("issues:open".into(), FactState::default());

        assert_eq!(outcome(&mut l, &resolve(&id, None)), Err(Refusal::NoCheck));
        assert_eq!(
            outcome(&mut l, &resolve(&id, Some("  "))),
            Err(Refusal::NoCheck)
        );
        let checked = resolve(&id, Some("CI on main passed in run 812"));
        assert_eq!(outcome(&mut l, &checked), Err(Refusal::StillReported));
        assert_eq!(l.items[0].status, ItemStatus::Open);

        // The watch stopped reporting it, but the fix's pull request is open.
        l.facts.remove("ci:build");
        l.item_mut(&id).unwrap().pr = Some(FixPr {
            number: 3,
            url: String::new(),
            state: "open".into(),
            checks: "green".into(),
            ..FixPr::default()
        });
        assert_eq!(outcome(&mut l, &checked), Err(Refusal::PrOpen));
        assert_eq!(l.items[0].status, ItemStatus::Open);

        l.item_mut(&id).unwrap().pr.as_mut().unwrap().state = "merged".into();
        assert_eq!(outcome(&mut l, &checked), Ok(id.clone()));
        assert_eq!(l.items[0].status, ItemStatus::Done);
        assert_eq!(
            l.items[0].note.as_deref(),
            Some("CI on main passed in run 812")
        );
        // `retire` keeps needing nothing of this.
        let mut l = ledger_with(&["Fix the red build"]);
        let id = l.items[0].id.clone();
        l.item_mut(&id).unwrap().sources = vec!["ci:build".into()];
        l.facts.insert("ci:build".into(), FactState::default());
        let retire = one(DoppelOp {
            op: "retire".into(),
            id: Some(id.clone()),
            ..DoppelOp::default()
        });
        assert_eq!(outcome(&mut l, &retire), Ok(id));
    }

    #[test]
    fn resolve_waits_for_a_failing_health_check_to_pass() {
        let mut l = ledger_with(&["Bring the API back"]);
        let id = l.items[0].id.clone();
        l.item_mut(&id).unwrap().sources = vec![format!("{}:p1", crate::doppel::WATCH_OPERATIONS)];
        l.knowledge.probes.push(crate::doppel::knowledge::Probe {
            id: "p1".into(),
            command: "curl -fsS -m 5 https://api.example/healthz".into(),
            status: ProbeStatus::Allowed,
            last_run_ms: 3,
            last_exit: Some(1),
            ..crate::doppel::knowledge::Probe::default()
        });
        let checked = resolve(&id, Some("the health check answers again"));
        assert_eq!(outcome(&mut l, &checked), Err(Refusal::StillReported));
        // A paused probe no longer runs: its old failure holds nothing open.
        l.knowledge.probes[0].paused = Some("paused".into());
        let mut paused = l.clone();
        assert_eq!(outcome(&mut paused, &checked), Ok(id.clone()));
        l.knowledge.probes[0].paused = None;
        // The next run passed.
        l.knowledge.probes[0].last_run_ms = 4;
        l.knowledge.probes[0].last_exit = Some(0);
        assert_eq!(outcome(&mut l, &checked), Ok(id));
        assert_eq!(l.items[0].status, ItemStatus::Done);
    }
}
