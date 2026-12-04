//! What a chat message changed, recorded by code (`message_effects`).
//!
//! A chat turn's ops are applied by code; each change the developer asked
//! for (an instruction, dropping one, a card, asking again before doppel
//! acts on its own) becomes a [`MessageEffect`], applied or refused with the
//! reason. The receipt doppel posts is written from these, never from the
//! model's reply, and is committed in the same transaction as the change
//! itself ([`super::store::DoppelStore::commit_turn`]).
//!
//! A message's ingest ([`effects_from_ingest`]) turns what the developer
//! asked for into effects; the confirmation rule ([`needs_confirmation`])
//! makes everything that narrows what doppel watches wait for a click;
//! [`apply`] and [`undo`] change the in-memory ledger the caller commits;
//! the wording ([`receipt_lines`], [`question_text`], [`view`]) is made
//! from the stored effect only.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::ledger::{
    MAX_PROMPT_CHARS, MAX_RULE_CHARS, MAX_TITLE_CHARS, MAX_WHY_CHARS, OpOutcome, clip,
};
use super::model::{
    DoppelOps, EscalationMode, Ledger, MessageScope, Refusal, ReplyCertainty, Rule, ThreadMessage,
    ThreadRole, WorkKind,
};
use super::secrets::redact_text;
use super::store::ReceiptRow;
use super::trust::Capability;

mod apply;
mod ingest;
mod wording;

pub use apply::{
    ApplyCtx, EMPTY_AFTER_REDACTION, EXCERPT_CHARS, FOCUS_CHANGED, NOTHING_TO_UNDO,
    TOO_MANY_COMMITMENTS, UNDO_CHANGED, apply, apply_all, closes, undo, writes_config,
};
pub use ingest::{
    ASKED_IN_THE_CHAT, CORRECTION_CHARS, DIRECTION_CHARS, IngestFacts, IngestResult, MAX_DUE_DAYS,
    NO_DATE, ONE_PROJECT, TASK_TITLE_CHARS, TASKS_NEED_A_PROJECT, effects_from_ingest,
    looks_pasted, needs_confirmation, parse_due,
};
pub use wording::{NOTED, choices, question_text, receipt_lines, view};

/// A message changes at most this many things; the rest wait for a reply.
pub const MAX_EFFECTS: usize = 4;
/// A message longer than this, in characters, was probably pasted.
pub const PASTED_CHARS: usize = 600;
/// A message with more lines than this was probably pasted.
pub const PASTED_LINES: usize = 8;
/// Gate G4 (plan 20): verdicts in the chat change cards only once the
/// owner ran the replay's chat arm. Until then every verdict is
/// `Recorded`: stored, read by learning (`verdicts_since`), but no card
/// changes. A code constant, not a setting.
pub const CARD_VERDICTS: bool = false;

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
    Ask {
        capability: Capability,
        scope: MessageScope,
    },
    /// What the developer said of the message they answered. `correction`,
    /// not `note`: the effect is flattened into [`MessageEffect`], which has
    /// its own `note`.
    Verdict {
        verdict: VerdictKind,
        item_id: Option<String>,
        correction: Option<String>,
        certainty: ReplyCertainty,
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
    /// They said they stopped working toward the current focus.
    Unfocus { focus_id: String, text: String },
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
            Self::Ask { .. } => "ask",
            Self::Verdict { .. } => "verdict",
            Self::Learned { .. } => "learned",
            Self::Focus { .. } => "focus",
            Self::Unfocus { .. } => "unfocus",
            Self::Promise { .. } => "promise",
            Self::Support { .. } => "support",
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

/// What the UI gets; all wording made here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

/// The effects of the ops a chat turn applied to the ledger: instructions
/// added or dropped, and cards. `outcomes` are the ledger's, `rules_before`
/// the rules as they were before (what an unrule dropped), `ledger` as the
/// turn left it. Upkeep ops (`know`, `forget`, `probe`, `claim`, `resolve`,
/// `reopen`, `retire`, `escalate`) write none. Numbered in turn order.
#[must_use]
pub fn from_turn(
    ops: &DoppelOps,
    outcomes: &[OpOutcome],
    rules_before: &[Rule],
    ledger: &Ledger,
    message_seq: u64,
    now_ms: u64,
) -> Vec<MessageEffect> {
    let mut out: Vec<MessageEffect> = Vec::new();
    for outcome in outcomes {
        let Some(op) = ops.ops.get(outcome.index) else {
            continue;
        };
        let effect = match (outcome.op.as_str(), &outcome.result) {
            ("rule", Ok(id)) => ledger.rules.iter().find(|r| &r.id == id).map(|rule| {
                let mut e = MessageEffect::new(
                    message_seq,
                    Effect::Instruction {
                        text: rule.text.clone(),
                        watch: rule.watch.clone(),
                        lean: Lean::Less,
                        scope: MessageScope::Project,
                        global_hint: false,
                        rule_id: Some(rule.id.clone()),
                    },
                    EffectState::Applied,
                    now_ms,
                );
                e.after = serde_json::to_value(rule).ok();
                e
            }),
            ("rule", Err(refusal)) => {
                let text = rule_text(op.note.as_deref());
                rule_refused(*refusal, &text).map(|note| {
                    MessageEffect::refused(
                        message_seq,
                        Effect::Instruction {
                            text,
                            watch: watch_of(op),
                            lean: Lean::Less,
                            scope: MessageScope::Project,
                            global_hint: false,
                            rule_id: None,
                        },
                        note,
                        now_ms,
                    )
                })
            }
            ("unrule", Ok(id)) => rules_before.iter().find(|r| &r.id == id).map(|rule| {
                let mut e = MessageEffect::new(
                    message_seq,
                    Effect::Unrule {
                        rule_id: rule.id.clone(),
                        text: rule.text.clone(),
                        watch: rule.watch.clone(),
                        scope: MessageScope::Project,
                    },
                    EffectState::Applied,
                    now_ms,
                );
                e.before = serde_json::to_value(rule).ok();
                e
            }),
            ("unrule", Err(refusal)) => unrule_refused(*refusal, "").map(|note| {
                MessageEffect::refused(
                    message_seq,
                    Effect::Unrule {
                        rule_id: op
                            .id
                            .as_deref()
                            .map(str::trim)
                            .unwrap_or_default()
                            .to_string(),
                        text: String::new(),
                        watch: None,
                        scope: MessageScope::Project,
                    },
                    note,
                    now_ms,
                )
            }),
            ("add", Ok(id)) => ledger.items.iter().find(|i| &i.id == id).map(|item| {
                let mut e = MessageEffect::new(
                    message_seq,
                    Effect::Task {
                        title: item.title.clone(),
                        why: item.why.clone(),
                        prompt: item.prompt.clone(),
                        item_id: Some(item.id.clone()),
                    },
                    EffectState::Applied,
                    now_ms,
                );
                e.after = Some(Value::String(item.id.clone()));
                e
            }),
            ("add", Err(refusal)) => refused_task(op, *refusal, message_seq, now_ms),
            _ => None,
        };
        out.extend(effect);
    }
    for (ord, e) in out.iter_mut().enumerate() {
        e.ord = u32::try_from(ord).unwrap_or(u32::MAX);
    }
    out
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

/// One chat turn, for the rows it posts.
#[derive(Debug, Clone, Copy)]
pub struct ChatTurn<'a> {
    /// The developer's message it answers.
    pub addressed: &'a ThreadMessage,
    pub run_id: &'a str,
    pub now_ms: u64,
    /// The model's reply.
    pub reply: Option<&'a str>,
    /// Why the run failed.
    pub error: Option<&'a str>,
}

/// The rows a chat turn posts, in order, all answering the developer's
/// message: the receipt (when anything was changed or refused; it reports
/// every effect), a "New: …" row per card it added, then the reply — or,
/// when the run failed, what went wrong, and when there is neither a reply
/// nor an effect, that nothing changed. Never a bare "Noted.".
#[must_use]
pub fn chat_rows(
    turn: &ChatTurn<'_>,
    effects: &[MessageEffect],
    receipt: Vec<String>,
) -> Vec<ReceiptRow> {
    let row =
        |role: ThreadRole, text: String, item_id: Option<String>, ords: Vec<u32>| ReceiptRow {
            message: answering(
                ThreadMessage {
                    at_ms: turn.now_ms,
                    role,
                    text,
                    item_id,
                    ..ThreadMessage::default()
                },
                Some(turn.addressed),
                Some(turn.run_id),
            ),
            ords,
        };
    let mut rows = Vec::new();
    if !receipt.is_empty() {
        rows.push(row(
            ThreadRole::Doppel,
            receipt.join("\n"),
            None,
            effects.iter().map(|e| e.ord).collect(),
        ));
    }
    for e in effects {
        if let (
            EffectState::Applied,
            Effect::Task {
                title,
                item_id: Some(id),
                ..
            },
        ) = (e.state, &e.effect)
        {
            rows.push(row(
                ThreadRole::Event,
                format!("New: {title}"),
                Some(id.clone()),
                Vec::new(),
            ));
        }
    }
    if let Some(reply) = turn.reply.map(str::trim).filter(|r| !r.is_empty()) {
        rows.push(row(ThreadRole::Doppel, reply.to_string(), None, Vec::new()));
    } else if let Some(error) = turn.error {
        rows.push(row(
            ThreadRole::Event,
            format!(
                "I could not answer just now ({}). Nothing was lost; ask again.",
                error.lines().next().unwrap_or("unknown error")
            ),
            None,
            Vec::new(),
        ));
    }
    if rows.is_empty() {
        rows.push(row(
            ThreadRole::Event,
            NO_ANSWER.to_string(),
            None,
            Vec::new(),
        ));
    }
    rows
}

#[cfg(test)]
mod tests;
