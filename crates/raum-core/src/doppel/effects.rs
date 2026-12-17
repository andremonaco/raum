//! What a chat message changed, recorded by code (`message_effects`).
//!
//! Each change the developer's message asked for (an instruction, dropping
//! one, a card, asking again before doppel acts on its own, leaving the web
//! out of what it starts on its own, an aim, a promise, …) becomes a
//! [`MessageEffect`], applied, waiting for their
//! click, or refused with the reason. The receipt doppel posts is written
//! from these, never from a model's reply, and is committed in the same
//! transaction as the change itself
//! ([`super::store::DoppelStore::commit_turn`]).
//!
//! A message's ingest ([`effects_from_ingest`]) turns what the developer
//! asked for into effects; the confirmation rule ([`needs_confirmation`])
//! makes deleting a note and anything pasted or answering outside text
//! wait for a click; everything else the developer typed applies at once,
//! with a receipt and Undo where there is something to undo. Work they
//! asked for (a start, work in several projects) is committed first and
//! started by the caller right after ([`Effect::after_commit`]);
//! [`apply`] and [`undo`] change the in-memory ledger the caller commits;
//! the wording ([`receipt_lines`], [`question_text`], [`view`]) is made
//! from the stored effect only.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::ledger::{MAX_PROMPT_CHARS, MAX_RULE_CHARS, MAX_TITLE_CHARS, MAX_WHY_CHARS, clip};
use super::model::{
    EscalationMode, MessageScope, Refusal, ReplyCertainty, ThreadMessage, WorkKind,
};
use super::outcome::DelegationTerms;
use super::secrets::redact_text;
use super::trust::Capability;
use super::understanding::Part;
use crate::config::{Level, WorkStage};

mod apply;
mod ingest;
mod wording;

pub use apply::{
    ApplyCtx, EMPTY_AFTER_REDACTION, EXCERPT_CHARS, NOTE_GONE, NOTHING_TO_UNDO,
    TOO_MANY_COMMITMENTS, UNDO_CHANGED, apply, apply_all, slot_missing, undo, writes_config,
};
pub use ingest::{
    ASKED_IN_THE_CHAT, CORRECTION_CHARS, DIRECTION_CHARS, EVERYWHERE, IngestFacts, IngestResult,
    MAX_DUE_DAYS, NO_DATE, ONE_PROJECT, TASK_TITLE_CHARS, WEB_MODE, at_most_prepared,
    effects_from_ingest, looks_pasted, needs_confirmation, never_merged, not_in_message, parse_due,
    said_in, stage_not_named,
};
pub use wording::{NOTED, choices, question_text, receipt_lines, view};

/// A message changes at most this many things; the rest wait for a reply.
pub const MAX_EFFECTS: usize = 4;
/// A message longer than this, in characters, was probably pasted.
pub const PASTED_CHARS: usize = 600;
/// A message with more lines than this was probably pasted.
pub const PASTED_LINES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectState {
    Applied,
    Awaiting,
    Declined,
    Refused,
    Undone,
    Failed,
    Recorded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lean {
    Less,
    More,
    Style,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    Agreed,
    Wrong,
    NotWanted,
    AlreadyHandled,
    Corrected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Accept,
    AcceptAll,
    Decline,
}

/// One change a chat message asked for. Flattened into [`MessageEffect`]:
/// no variant may have a field named `kind` (the tag) or like a field of
/// `MessageEffect`, or it would not read back as written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Effect {
    Instruction {
        text: String,
        watch: Option<String>,
        lean: Lean,
        scope: MessageScope,
        global_hint: bool,
        rule_id: Option<String>,
    },
    Unrule {
        rule_id: String,
        text: String,
        watch: Option<String>,
        scope: MessageScope,
    },
    Task {
        title: String,
        why: String,
        prompt: String,
        item_id: Option<String>,
    },
    Start {
        item_id: String,
        mode: EscalationMode,
    },
    /// A piece of work for several projects at once (one message under
    /// `@all`, or one that says it is meant for every project): a card in
    /// each and, with `mode`, the start they asked for. Code makes them
    /// after the turn is committed ([`Self::after_commit`]); `projects` are
    /// picked by code from where doppel is on, the message's own first.
    Tasks {
        title: String,
        why: String,
        prompt: String,
        mode: Option<EscalationMode>,
        projects: Vec<ProjectRef>,
    },
    /// The developer asked doppel to work on dependency updates now: in each
    /// of `projects`, code starts a fix (or an investigation) of every update
    /// doppel follows that one settles, after the turn is committed.
    Updates {
        mode: EscalationMode,
        projects: Vec<ProjectRef>,
    },
    Ask {
        capability: Capability,
        scope: MessageScope,
    },
    /// They said how much doppel should do in one stage of their work
    /// ("handle releases", "only tell me about deploys"): the setup's level
    /// for it, here or in every project. Only their own typed words that
    /// name the stage change it ([`WorkStage::named_in`]); pasted text, or a
    /// reply to text written outside the team, waits for a click. The
    /// receipt says the change, and Undo restores what was there.
    Stage {
        stage: WorkStage,
        level: Level,
        scope: MessageScope,
    },
    /// They want research doppel starts on its own to leave the web alone
    /// (`[doppel] research_web = false`). A take-back: nothing a message says
    /// switches the web on; only Undo on this receipt, or the config, does.
    WebOff { scope: MessageScope },
    /// What the developer said of the message they answered. `correction`,
    /// not `note`: the effect is flattened into [`MessageEffect`], which has
    /// its own `note`.
    Verdict {
        verdict: VerdictKind,
        item_id: Option<String>,
        correction: Option<String>,
        certainty: ReplyCertainty,
        /// The duty the answered message tells of, when the reply decided
        /// it (`duty::work::apply_reply`, applied by the caller to the duty
        /// store; nothing on the ledger, and no Undo: its ⋯ menu decides
        /// again).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duty_id: Option<String>,
    },
    /// doppel muted a category by itself; attached to its own notice row.
    Learned { rule_id: String, watch: String },
    /// The developer said what they are working toward (owner focus).
    /// `work`, not `kind`: the enum's tag is `kind`.
    Focus {
        text: String,
        work: Option<WorkKind>,
        due_ms: Option<u64>,
    },
    /// They promised something by a date. `about` is set by code, never by
    /// the model; `commitment_id` once it is stored.
    Promise {
        text: String,
        due_ms: u64,
        about: Option<String>,
        commitment_id: Option<String>,
    },
    /// They said whether people rely on what the project releases or runs.
    Support {
        commitment_id: String,
        subject: String,
        relied_on: bool,
    },
    /// They said how the project works. `text` is their own words, cut from
    /// their message by code; `part` only on a part slot, with a name and
    /// values found in the message. `slot` is `stage.slot`.
    Note {
        slot: String,
        text: String,
        part: Option<Part>,
    },
    /// They said a noted entry is wrong. `text` is the entry's, copied by
    /// code; `pauses`: checks built from its part pause.
    Wrong {
        entry_id: String,
        text: String,
        pauses: bool,
    },
    /// They handed doppel a result to own, read by code from their own
    /// words (`outcome::read_delegation`), never from the ingestion's
    /// reading. The service decides it: `Applied` once accepted, with the
    /// receipt code made from the record as its `note`; `Awaiting` until
    /// they click on exactly these terms; `Refused` with the one question,
    /// or why not. `outcome_id`: the outcome this message opened.
    Outcome {
        terms: DelegationTerms,
        outcome_id: Option<String>,
    },
}

impl Effect {
    /// Its serde tag (`"instruction"`, `"task"`, …), as the `kind` column
    /// stores it.
    #[must_use]
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Instruction { .. } => "instruction",
            Self::Unrule { .. } => "unrule",
            Self::Task { .. } => "task",
            Self::Start { .. } => "start",
            Self::Tasks { .. } => "tasks",
            Self::Updates { .. } => "updates",
            Self::Ask { .. } => "ask",
            Self::WebOff { .. } => "web_off",
            Self::Stage { .. } => "stage",
            Self::Verdict { .. } => "verdict",
            Self::Learned { .. } => "learned",
            Self::Focus { .. } => "focus",
            Self::Promise { .. } => "promise",
            Self::Support { .. } => "support",
            Self::Note { .. } => "note",
            Self::Wrong { .. } => "wrong",
            Self::Outcome { .. } => "outcome",
        }
    }

    /// The card it is about, if any.
    #[must_use]
    pub fn item_id(&self) -> Option<&str> {
        match self {
            Self::Task { item_id, .. } | Self::Verdict { item_id, .. } => item_id.as_deref(),
            Self::Start { item_id, .. } => Some(item_id.as_str()).filter(|id| !id.is_empty()),
            _ => None,
        }
    }

    /// Is it carried out after the turn is committed (a start, work in
    /// several projects, the first read of an outcome it opened)? Committed
    /// first, so a crash can lose it but never do it twice.
    #[must_use]
    pub fn after_commit(&self) -> bool {
        matches!(
            self,
            Self::Start { .. }
                | Self::Tasks { .. }
                | Self::Updates { .. }
                | Self::Outcome {
                    outcome_id: Some(_),
                    ..
                }
        )
    }
}

/// A project an effect names: its slug, and its name as the chat says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRef {
    pub slug: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageEffect {
    /// Its row in `message_effects`: filled by every store read and by
    /// `commit_turn`, `0` until then. Confirm and Undo address an effect by
    /// it; `(project, message_seq, ord)` stays the key that keeps a retry
    /// from writing it twice.
    #[serde(skip)]
    pub id: u64,
    pub message_seq: u64,
    pub ord: u32,
    #[serde(flatten)]
    pub effect: Effect,
    pub state: EffectState,
    pub before: Option<Value>,
    pub after: Option<Value>,
    pub receipt_seq: Option<u64>,
    /// Why refused or failed.
    pub note: Option<String>,
    /// Mirrored in the column: a config write is still owed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pending_write: bool,
    /// It waited for the developer's click: its row is a question, and once
    /// answered the row says how ([`EffectView::outcome`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub asked: bool,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

/// What the UI gets; all wording made here. camelCase on the wire, like
/// the view it arrives in (`DoppelEffect` in `frontend/src/lib/doppel.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectView {
    /// The effect's row id, for Confirm and Undo.
    pub id: u64,
    pub message_seq: u64,
    pub ord: u32,
    pub kind: &'static str,
    pub state: EffectState,
    pub receipt_seq: Option<u64>,
    pub item_id: Option<String>,
    pub line: String,
    pub choices: Vec<EffectChoice>,
    pub undo_label: Option<String>,
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectChoice {
    pub choice: Choice,
    pub label: String,
}

/// A verdict the developer gave in the chat, as learning reads it
/// ([`super::store::DoppelStore::verdicts_since`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaidVerdict {
    /// The developer's message.
    pub message_seq: u64,
    /// The message it answered (that message's `reply_to`).
    pub answered_seq: Option<u64>,
    pub item_id: Option<String>,
    pub at_ms: u64,
    pub verdict: VerdictKind,
    /// The correction it carries.
    pub note: Option<String>,
    pub certainty: ReplyCertainty,
    pub state: EffectState,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(b: &bool) -> bool {
    !*b
}

/// The location key of a global setting in a `before` / `after` map; any
/// other key is a project slug.
pub const EVERY_PROJECT: &str = "*";
/// An instruction in `config.toml`, by its location value.
pub const PRESENT: &str = "present";
/// A project's stage that follows every project's, by its location value.
pub const INHERIT: &str = "inherit";
/// A stage changed before the setup ran.
pub const NO_SETUP: &str =
    "Not changed: first set how much I do in each stage of your work, in doppel's space.";
pub const ABSENT: &str = "absent";
/// A config write found the setting changed since the turn was committed.
pub const CHANGED_SINCE: &str = "It changed since; nothing was saved.";
/// A chat turn with no answer and nothing changed.
pub const NO_ANSWER: &str = "doppel had no answer to this, and nothing changed.";

/// `{key: value}`: one location of a `before` / `after` map.
#[must_use]
pub fn location(key: &str, value: &str) -> Value {
    let mut map = serde_json::Map::new();
    map.insert(key.to_string(), Value::String(value.to_string()));
    Value::Object(map)
}

impl MessageEffect {
    /// An effect of the developer's message `message_seq`, numbered later.
    #[must_use]
    pub fn new(message_seq: u64, effect: Effect, state: EffectState, now_ms: u64) -> Self {
        Self {
            id: 0,
            message_seq,
            ord: 0,
            effect,
            state,
            before: None,
            after: None,
            receipt_seq: None,
            note: None,
            pending_write: false,
            asked: false,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        }
    }

    /// Refused by code, with what the receipt says about it.
    #[must_use]
    pub fn refused(message_seq: u64, effect: Effect, note: String, now_ms: u64) -> Self {
        Self {
            note: Some(note),
            ..Self::new(message_seq, effect, EffectState::Refused, now_ms)
        }
    }

    /// The serde tag of its effect (`"instruction"`, `"task"`, …).
    #[must_use]
    pub fn kind(&self) -> String {
        self.effect.kind_name().to_string()
    }
}

/// What doing it on its own is called in a sentence.
#[must_use]
pub fn doing(capability: Capability) -> &'static str {
    match capability {
        Capability::Research => "investigating",
        Capability::Fix => "starting fixes",
        Capability::Observe => "running health checks",
    }
}

/// The location value of `research_web` in a `before` / `after` map.
pub const WEB_ON: &str = "on";
pub const WEB_OFF: &str = "off";

/// [`WEB_ON`] or [`WEB_OFF`].
#[must_use]
pub fn web_label(on: bool) -> &'static str {
    if on { WEB_ON } else { WEB_OFF }
}

/// The receipt of asking again about something that is already off.
#[must_use]
pub fn already_off(capability: Capability, project: &str) -> String {
    let doing = doing(capability);
    let mut chars = doing.chars();
    let first = chars.next().map(|c| c.to_uppercase().collect::<String>());
    format!(
        "{}{} is already off in {project}.",
        first.unwrap_or_default(),
        chars.as_str()
    )
}

/// The instruction text as a rule stores it.
#[must_use]
pub fn rule_text(note: Option<&str>) -> String {
    clip(&redact_text(note.unwrap_or_default()), MAX_RULE_CHARS)
}

/// What the receipt says about an instruction code did not save. `None`
/// for refusals a chat turn never shows (an empty one).
#[must_use]
pub fn rule_refused(refusal: Refusal, text: &str) -> Option<String> {
    match refusal {
        Refusal::OutsideText => Some(format!(
            "Not saved: \"{text}\". This turn read text from outside your team. \
             Say it again in a message of its own."
        )),
        Refusal::Duplicate => Some(format!("Already noted: \"{text}\"")),
        Refusal::Full => Some(format!(
            "Not saved: \"{text}\". There are too many instructions."
        )),
        _ => None,
    }
}

/// What the receipt says about an unrule code did not apply.
#[must_use]
pub fn unrule_refused(refusal: Refusal, text: &str) -> Option<String> {
    match refusal {
        Refusal::OutsideText if text.is_empty() => Some(
            "Not removed: that instruction. This turn read text from outside your team. \
             Say it again in a message of its own."
                .to_string(),
        ),
        Refusal::OutsideText => Some(format!(
            "Not removed: \"{text}\". This turn read text from outside your team. \
             Say it again in a message of its own."
        )),
        Refusal::NotFound => Some("No such instruction to remove.".to_string()),
        _ => None,
    }
}

/// What the receipt says about a card code did not add.
#[must_use]
pub fn add_refused(refusal: Refusal, title: &str) -> Option<String> {
    let why = match refusal {
        Refusal::NoEvidence => "no evidence for it",
        Refusal::Duplicate => "it is already on the list",
        Refusal::TurnedDown => "you turned it down before",
        Refusal::SwitchedOff => "you switched that off",
        Refusal::Full => "too many open cards",
        _ => return None,
    };
    Some(format!("Not added: {title} ({why})."))
}

/// A refused `Task` for an `add` op that never reached the ledger.
#[must_use]
pub fn refused_task(
    op: &super::model::DoppelOp,
    refusal: Refusal,
    message_seq: u64,
    now_ms: u64,
) -> Option<MessageEffect> {
    let title = clip(
        &redact_text(op.title.as_deref().unwrap_or_default()),
        MAX_TITLE_CHARS,
    );
    if title.is_empty() {
        return None;
    }
    let note = add_refused(refusal, &title)?;
    let effect = Effect::Task {
        why: clip(
            &redact_text(op.why.as_deref().unwrap_or_default()),
            MAX_WHY_CHARS,
        ),
        prompt: clip(
            &redact_text(op.prompt.as_deref().unwrap_or_default()),
            MAX_PROMPT_CHARS,
        ),
        title,
        item_id: None,
    };
    Some(MessageEffect::refused(message_seq, effect, note, now_ms))
}

fn watch_of(op: &super::model::DoppelOp) -> Option<String> {
    op.watch
        .as_deref()
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_string)
}

/// The turn could not be saved: nothing it would have changed was kept,
/// and no config is written for it.
pub fn mark_failed(effects: &mut [MessageEffect], error: &str, now_ms: u64) {
    for e in effects {
        e.state = EffectState::Failed;
        e.note = Some(error.to_string());
        e.pending_write = false;
        e.updated_at_ms = now_ms;
    }
}

/// What the receipt says when saving failed.
#[must_use]
pub fn failed_line(error: &str) -> String {
    format!("I could not save that ({error}).")
}

/// `message` as a run posts it: with the run's id and, in a chat turn,
/// answering the developer's message it was asked about (explicitly: the
/// turn was started for it).
#[must_use]
pub fn answering(
    mut message: ThreadMessage,
    addressed: Option<&ThreadMessage>,
    run_id: Option<&str>,
) -> ThreadMessage {
    message.run_id = run_id.map(str::to_string);
    if let Some(addressed) = addressed {
        message.reply_to = Some(addressed.seq);
        message.reply_certainty = Some(ReplyCertainty::Explicit);
    }
    message
}

#[cfg(test)]
mod tests;
