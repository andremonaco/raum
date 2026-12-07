//! A message's ingest: the ops the tool-less ingest run returned, turned
//! into effects by code. The model only classifies; what an effect holds
//! (a rule's id, a commitment, the duty a promise is about) is checked or
//! filled here, and what narrows what doppel watches waits for a click.

use std::collections::BTreeMap;
use std::fmt;

use super::{
    CARD_VERDICTS, Effect, EffectState, Lean, MAX_EFFECTS, MessageEffect, PASTED_CHARS,
    PASTED_LINES, VerdictKind, rule_text, watch_of,
};
use crate::doppel::knowledge::{Probe, ProbeStatus};
use crate::doppel::ledger::{MAX_PROMPT_CHARS, MAX_WHY_CHARS, clip, title_key};
use crate::doppel::model::{
    DoppelItem, DoppelOp, DoppelOps, EscalationMode, MessageScope, ReplyCertainty, WorkKind,
};
use crate::doppel::secrets::redact_text;
use crate::doppel::situation::{CommitmentKind, FILES_SERVICE_ID, FocusSource, Situation};
use crate::doppel::trust::Capability;
use crate::doppel::understanding::recipe::RecipeStatus;
use crate::doppel::understanding::{Part, ScopeFrom, ScopeValue, Understanding, parse_slot};
use crate::usage::time::{MS_PER_DAY, local_day_label, parse_rfc3339_ms};

/// A task's title in the chat, at most.
pub const TASK_TITLE_CHARS: usize = 70;
/// A focus or a promise, at most.
pub const DIRECTION_CHARS: usize = 120;
/// A correction, at most.
pub const CORRECTION_CHARS: usize = 600;
/// How far ahead a named date may be.
pub const MAX_DUE_DAYS: i64 = 400;

/// What a task says it is for when the developer did not say.
pub const ASKED_IN_THE_CHAT: &str = "You asked for this in the chat.";
pub const TASKS_NEED_A_PROJECT: &str =
    "Tasks need a project: start the message with @ and its name.";
pub const ONE_PROJECT: &str = "This is about one project: start the message with @ and its name.";
pub const NO_DATE: &str = "Not saved: I could not tell the date. Say it again with the date.";
/// A note whose words code could not find in the message.
pub const NOT_OWN_WORDS: &str = "Not noted: I keep only your own words, and I could not find them \
     in your message. Say it again in one sentence.";
/// A quote [`own_words`] takes, in characters (whitespace collapsed).
pub const OWN_WORDS_MIN: usize = 3;
pub const OWN_WORDS_MAX: usize = 240;

/// A note naming `value`, which is not in the message.
#[must_use]
pub fn not_in_message(value: &str) -> String {
    format!("Not noted: `{value}` is not in your message, and I do not guess names.")
}

/// The `ask` op's `mode` that takes the web back from research doppel
/// starts on its own ([`Effect::WebOff`]).
pub const WEB_MODE: &str = "web";

/// The ops an ingest can return that change something.
const RECOGNISED: [&str; 13] = [
    "instruction",
    "unrule",
    "task",
    "ask",
    "verdict",
    "focus",
    "unfocus",
    "promise",
    "relied_on",
    "note",
    "wrong",
    "leave_out",
    "decline_recipe",
];

/// Over [`PASTED_CHARS`] characters, over [`PASTED_LINES`] lines, or a code
/// fence: text the developer probably pasted rather than wrote, whose
/// orders are not theirs.
#[must_use]
pub fn looks_pasted(text: &str) -> bool {
    text.chars().count() > PASTED_CHARS
        || text.lines().count() > PASTED_LINES
        || text.contains("```")
}

/// What code knows about the message, for checking what its ingest said.
pub struct IngestFacts<'a> {
    pub message_seq: u64,
    pub scope: MessageScope,
    pub project_name: &'a str,
    /// [`looks_pasted`] of the message.
    pub pasted: bool,
    /// How it answers a message, when it does.
    pub certainty: Option<ReplyCertainty>,
    /// The card the answered message is about.
    pub answered_card: Option<&'a DoppelItem>,
    /// The answered message came from text written outside the team.
    pub answered_outside: bool,
    /// The project's standing instructions: id, text, watch.
    pub rules: &'a [(String, String, Option<String>)],
    /// Is this a watch an instruction can switch off
    /// (`sources::is_source_id`)?
    pub watch_ok: &'a dyn Fn(&str) -> bool,
    /// The project's situation, from its ledger.
    pub situation: &'a Situation,
    /// The local UTC offset, in minutes.
    pub offset_min: i32,
    /// The duty subject of the answered row (`issue:12`), when that row
    /// carries a duty. A promise is about it, and only when the message is
    /// an explicit reply (`certainty`).
    pub about: Option<String>,
    /// The developer's message as stored (so already redacted): a note
    /// keeps only words found in it.
    pub message: &'a str,
    /// The project's model (an empty one under `scope == All`): what
    /// `wrong` and `leave_out` may name.
    pub understanding: &'a Understanding,
    /// The project's checks: whether a `wrong` pauses any.
    pub probes: &'a [Probe],
}

impl fmt::Debug for IngestFacts<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IngestFacts")
            .field("message_seq", &self.message_seq)
            .field("scope", &self.scope)
            .field("project_name", &self.project_name)
            .field("pasted", &self.pasted)
            .field("certainty", &self.certainty)
            .field("answered_card", &self.answered_card.map(|c| &c.id))
            .field("answered_outside", &self.answered_outside)
            .field("rules", &self.rules.len())
            .field("offset_min", &self.offset_min)
            .field("about", &self.about)
            .field("message", &self.message.len())
            .field("entries", &self.understanding.entries.len())
            .field("probes", &self.probes.len())
            .finish_non_exhaustive()
    }
}

/// The effects of one message, and whether it also wants an answer in
/// words (a question, or something code could not take as said).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IngestResult {
    pub effects: Vec<MessageEffect>,
    pub wants_reply: bool,
}

/// The end of local day `YYYY-MM-DD` (the only form taken), or `None` when
/// it is not a date, before today, or more than [`MAX_DUE_DAYS`] days ahead.
#[must_use]
pub fn parse_due(s: &str, offset_min: i32, now_ms: u64) -> Option<u64> {
    let s = s.trim();
    let shape = s.len() == 10
        && s.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if !shape {
        return None;
    }
    let midnight_utc = parse_rfc3339_ms(&format!("{s}T00:00:00Z"))?;
    // "2026-02-30" parses as a later day: only a date that reads back the
    // same is one.
    if local_day_label(midnight_utc, 0) != s {
        return None;
    }
    let day = midnight_utc.div_euclid(MS_PER_DAY);
    let offset = i64::from(offset_min) * 60_000;
    let today = (i64::try_from(now_ms).ok()? + offset).div_euclid(MS_PER_DAY);
    if day < today || day - today > MAX_DUE_DAYS {
        return None;
    }
    u64::try_from((day + 1) * MS_PER_DAY - offset - 1).ok()
}

fn text_of(value: Option<&str>, max: usize) -> String {
    clip(&redact_text(value.unwrap_or_default().trim()), max)
}

fn word(value: Option<&String>) -> String {
    value
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

/// `text` with every run of whitespace one space, trimmed, as characters.
fn collapsed(text: &str) -> Vec<char> {
    let mut out: Vec<char> = Vec::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if out.last().is_some_and(|l| *l != ' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    if out.last() == Some(&' ') {
        out.pop();
    }
    out
}

fn same_letter(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// The developer's own words for `quote`: found in `message` with
/// whitespace collapsed in both and letter case ignored, and returned as the
/// message spells them. `None` when the quote is under [`OWN_WORDS_MIN`] or
/// over [`OWN_WORDS_MAX`] characters, or not in the message. Quote marks
/// around the whole quote are not part of it.
#[must_use]
pub fn own_words(message: &str, quote: &str) -> Option<String> {
    let quote = quote
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\u{201c}' | '\u{201d}' | '\'' | '`'));
    let q = collapsed(quote);
    if q.len() < OWN_WORDS_MIN || q.len() > OWN_WORDS_MAX {
        return None;
    }
    let m = collapsed(message);
    if q.len() > m.len() {
        return None;
    }
    (0..=m.len() - q.len())
        .find(|&at| q.iter().zip(&m[at..]).all(|(a, b)| same_letter(*a, *b)))
        .map(|at| m[at..at + q.len()].iter().collect())
}

/// A character that makes a word go on (`web` in `webapp`, `rg-web`).
fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Characters that join two words into one name (`web.app`, `a/b`, `x:y`).
fn joiner(c: char) -> bool {
    matches!(c, '.' | '/' | ':')
}

/// `value` is in `message` exactly (letter case too), as a name of its own:
/// no word character right before or after it, and no `.`, `/` or `:`
/// joining it to one. `web` is in "Sentry, project web" and `rg-web` in "it
/// is in rg-web.", but `web` is not in "webapp" or "web.app".
#[must_use]
pub fn said_in(message: &str, value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let chars: Vec<char> = message.chars().collect();
    let v: Vec<char> = value.chars().collect();
    if v.len() > chars.len() {
        return false;
    }
    let free_before = |at: usize| match at.checked_sub(1).map(|i| chars[i]) {
        None => true,
        Some(c) if word_char(c) => false,
        Some(c) if joiner(c) => !at.checked_sub(2).is_some_and(|i| word_char(chars[i])),
        Some(_) => true,
    };
    let free_after = |end: usize| match chars.get(end) {
        None => true,
        Some(c) if word_char(*c) => false,
        Some(c) if joiner(*c) => !chars.get(end + 1).is_some_and(|n| word_char(*n)),
        Some(_) => true,
    };
    (0..=chars.len() - v.len())
        .any(|at| chars[at..at + v.len()] == v[..] && free_before(at) && free_after(at + v.len()))
}

/// The part a note names: `title` as `provider:name`, `sources` as
/// `key=value` (entries without `=` ignored), scope values from message
/// `seq`. `Ok(None)` when no part is named; `Err(value)` for the first name
/// or value that is not in the message.
fn noted_part(op: &DoppelOp, message: &str, seq: u64) -> Result<Option<Part>, String> {
    let Some((provider, name)) = op
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .and_then(|t| t.split_once(':'))
    else {
        return Ok(None);
    };
    let (provider, name) = (provider.trim().to_ascii_lowercase(), name.trim());
    if provider.is_empty() || name.is_empty() {
        return Ok(None);
    }
    if !said_in(message, name) {
        return Err(name.to_string());
    }
    let mut scope = BTreeMap::new();
    for entry in op.sources.iter().flatten() {
        let Some((key, value)) = entry.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() {
            continue;
        }
        if !said_in(message, value) {
            return Err(value.to_string());
        }
        scope.insert(
            key.to_string(),
            ScopeValue {
                value: value.to_string(),
                from: ScopeFrom::Message { seq },
            },
        );
    }
    Ok(Some(Part {
        provider,
        name: name.to_string(),
        scope,
        deployed: None,
    }))
}

/// Allowed checks, still running, built from entry `id`'s part: what
/// calling it wrong pauses.
#[must_use]
pub(crate) fn pauses_checks(probes: &[Probe], id: &str) -> bool {
    probes.iter().any(|p| {
        p.part.as_deref() == Some(id) && p.status == ProbeStatus::Allowed && p.paused.is_none()
    })
}

fn verdict_kind(op: &DoppelOp) -> Option<VerdictKind> {
    Some(match word(op.kind.as_ref()).as_str() {
        "agreed" => VerdictKind::Agreed,
        "wrong" => VerdictKind::Wrong,
        "not_wanted" => VerdictKind::NotWanted,
        "already_handled" => VerdictKind::AlreadyHandled,
        "corrected" => VerdictKind::Corrected,
        _ => return None,
    })
}

/// The effects of a message's ingest: the first [`MAX_EFFECTS`] ops that
/// ask for a change, in order, each checked against what code knows. A
/// `question`, an op code could not take as said, or more than four set
/// `wants_reply`. Each effect waits for a click when
/// [`needs_confirmation`] says so, and is otherwise `Applied` (the caller
/// applies it, which may still refuse it). While [`CARD_VERDICTS`] is off,
/// every verdict is only recorded.
#[must_use]
pub fn effects_from_ingest(ops: &DoppelOps, f: &IngestFacts<'_>, now_ms: u64) -> IngestResult {
    ingest_with(ops, f, now_ms, CARD_VERDICTS)
}

/// [`effects_from_ingest`] with the verdict gate given.
pub(crate) fn ingest_with(
    ops: &DoppelOps,
    f: &IngestFacts<'_>,
    now_ms: u64,
    card_verdicts: bool,
) -> IngestResult {
    let mut out = IngestResult::default();
    let mut handled = 0;
    for op in &ops.ops {
        let name = op.op.trim().to_ascii_lowercase();
        if name == "question" {
            out.wants_reply = true;
            continue;
        }
        if !RECOGNISED.contains(&name.as_str()) {
            continue;
        }
        if handled == MAX_EFFECTS {
            out.wants_reply = true;
            break;
        }
        handled += 1;
        match effects_of(&name, op, f, now_ms, card_verdicts) {
            Some(effects) => out.effects.extend(effects),
            None => out.wants_reply = true,
        }
    }
    for (ord, e) in out.effects.iter_mut().enumerate() {
        e.ord = u32::try_from(ord).unwrap_or(u32::MAX);
        e.message_seq = f.message_seq;
        e.asked = e.state == EffectState::Awaiting;
    }
    out
}

/// The effects of one op: none when it is dropped quietly, `None` when it
/// is dropped and the developer should get an answer.
#[allow(clippy::too_many_lines)]
fn effects_of(
    name: &str,
    op: &DoppelOp,
    f: &IngestFacts<'_>,
    now_ms: u64,
    card_verdicts: bool,
) -> Option<Vec<MessageEffect>> {
    let seq = f.message_seq;
    let new = |effect: Effect| {
        let state = if needs_confirmation(&effect, f) {
            EffectState::Awaiting
        } else {
            EffectState::Applied
        };
        MessageEffect::new(seq, effect, state, now_ms)
    };
    let refused =
        |effect: Effect, note: &str| MessageEffect::refused(seq, effect, note.to_string(), now_ms);
    let project_only = f.scope == MessageScope::All;
    Some(match name {
        "instruction" => {
            let text = rule_text(op.note.as_deref());
            if text.is_empty() {
                return Some(Vec::new());
            }
            let lean = match word(op.kind.as_ref()).as_str() {
                "more" => Lean::More,
                "style" => Lean::Style,
                _ => Lean::Less,
            };
            vec![new(Effect::Instruction {
                text,
                watch: watch_of(op).filter(|w| (f.watch_ok)(w)),
                lean,
                scope: f.scope,
                global_hint: word(op.mode.as_ref()) == "global" && f.scope == MessageScope::Project,
                rule_id: None,
            })]
        }
        "unrule" => {
            let id = op.id.as_deref().map(str::trim).unwrap_or_default();
            let (rule_id, text, watch) = f.rules.iter().find(|(rid, _, _)| rid == id)?;
            vec![new(Effect::Unrule {
                rule_id: rule_id.clone(),
                text: text.clone(),
                watch: watch.clone(),
                scope: f.scope,
            })]
        }
        "task" => {
            let title = text_of(op.title.as_deref(), TASK_TITLE_CHARS);
            if title.is_empty() {
                return Some(Vec::new());
            }
            let why = Some(text_of(op.why.as_deref(), MAX_WHY_CHARS))
                .filter(|w| !w.is_empty())
                .unwrap_or_else(|| ASKED_IN_THE_CHAT.to_string());
            let prompt = Some(text_of(op.prompt.as_deref(), MAX_PROMPT_CHARS))
                .filter(|p| !p.is_empty())
                .unwrap_or_else(|| title.clone());
            let task = Effect::Task {
                title,
                why,
                prompt,
                item_id: None,
            };
            if project_only {
                return Some(vec![refused(task, TASKS_NEED_A_PROJECT)]);
            }
            let start = match word(op.mode.as_ref()).as_str() {
                "research" => Some(EscalationMode::Research),
                "fix" => Some(EscalationMode::Fix),
                _ => None,
            };
            let mut effects = vec![new(task)];
            // Its card is filled in once the task is applied.
            effects.extend(start.map(|mode| {
                new(Effect::Start {
                    item_id: String::new(),
                    mode,
                })
            }));
            effects
        }
        "ask" => {
            let mode = word(op.mode.as_ref());
            // Leaving the web out of what doppel starts on its own: a flag,
            // not an autonomy, and only ever switched off from here.
            if mode == WEB_MODE {
                return Some(vec![new(Effect::WebOff { scope: f.scope })]);
            }
            let capability = Capability::ALL.into_iter().find(|c| c.key() == mode)?;
            vec![new(Effect::Ask {
                capability,
                scope: f.scope,
            })]
        }
        "verdict" => {
            let Some(certainty) = f.certainty else {
                return Some(Vec::new());
            };
            let Some(verdict) = verdict_kind(op) else {
                return Some(Vec::new());
            };
            let correction = Some(text_of(op.note.as_deref(), CORRECTION_CHARS))
                .filter(|c| verdict == VerdictKind::Corrected && !c.is_empty());
            if verdict == VerdictKind::Corrected && correction.is_none() {
                return Some(Vec::new());
            }
            let card = f.answered_card;
            // A run that read outside text changes no card (merge notes,
            // ruling 3): what it said of one is only recorded.
            let on_card = card_verdicts
                && !f.answered_outside
                && card.is_some_and(|c| match verdict {
                    VerdictKind::Agreed | VerdictKind::Corrected => true,
                    _ => c.status.is_live(),
                });
            let mut e = new(Effect::Verdict {
                verdict,
                item_id: card.map(|c| c.id.clone()),
                correction,
                certainty,
                duty_id: None,
            });
            if !on_card {
                e.state = EffectState::Recorded;
            }
            vec![e]
        }
        "focus" => {
            let text = text_of(op.note.as_deref(), DIRECTION_CHARS);
            if text.is_empty() {
                return Some(Vec::new());
            }
            let focus = Effect::Focus {
                text: text.clone(),
                work: op.kind.as_deref().map(str::trim).and_then(WorkKind::parse),
                due_ms: op
                    .due
                    .as_deref()
                    .and_then(|d| parse_due(d, f.offset_min, now_ms)),
            };
            if project_only {
                return Some(vec![refused(focus, ONE_PROJECT)]);
            }
            let same = f.situation.live_focus(now_ms).is_some_and(|live| {
                live.set_by == FocusSource::Owner && title_key(&live.text) == title_key(&text)
            });
            if same {
                return Some(Vec::new());
            }
            vec![new(focus)]
        }
        "unfocus" => {
            if project_only {
                return Some(vec![refused(
                    Effect::Unfocus {
                        focus_id: String::new(),
                        text: String::new(),
                    },
                    ONE_PROJECT,
                )]);
            }
            let focus = f.situation.live_focus(now_ms)?;
            vec![new(Effect::Unfocus {
                focus_id: focus.id.clone(),
                text: focus.text.clone(),
            })]
        }
        "promise" => {
            let text = text_of(op.note.as_deref(), DIRECTION_CHARS);
            if text.is_empty() {
                return Some(Vec::new());
            }
            let due = op
                .due
                .as_deref()
                .and_then(|d| parse_due(d, f.offset_min, now_ms));
            // Only an explicit reply to a row about a duty says which
            // duty the promise is about; a guessed reply never does.
            let about = f
                .about
                .clone()
                .filter(|_| f.certainty == Some(ReplyCertainty::Explicit));
            let promise = Effect::Promise {
                text,
                due_ms: due.unwrap_or(0),
                about,
                commitment_id: None,
            };
            if project_only {
                return Some(vec![refused(promise, ONE_PROJECT)]);
            }
            if due.is_none() {
                return Some(vec![refused(promise, NO_DATE)]);
            }
            vec![new(promise)]
        }
        "relied_on" => {
            let id = op.id.as_deref().map(str::trim).unwrap_or_default();
            let relied_on = match word(op.kind.as_ref()).as_str() {
                "yes" => true,
                "no" => false,
                _ => return None,
            };
            if project_only {
                return Some(vec![refused(
                    Effect::Support {
                        commitment_id: id.to_string(),
                        subject: String::new(),
                        relied_on,
                    },
                    ONE_PROJECT,
                )]);
            }
            let listed = f.situation.commitments.iter().find(|c| {
                c.id == id && matches!(c.kind, CommitmentKind::Release | CommitmentKind::Service)
            });
            let subject = match listed {
                Some(c) => c.subject.clone(),
                None if id == FILES_SERVICE_ID => String::new(),
                None => return None,
            };
            vec![new(Effect::Support {
                commitment_id: id.to_string(),
                subject,
                relied_on,
            })]
        }
        "note" => {
            let kind = op.kind.as_deref().map(str::trim).unwrap_or_default();
            if project_only {
                return Some(vec![refused(
                    Effect::Note {
                        slot: kind.to_string(),
                        text: String::new(),
                        part: None,
                    },
                    ONE_PROJECT,
                )]);
            }
            let slot = parse_slot(kind)?;
            let Some(text) = own_words(f.message, op.note.as_deref().unwrap_or_default()) else {
                return Some(vec![refused(
                    Effect::Note {
                        slot: slot.kind(),
                        text: String::new(),
                        part: None,
                    },
                    NOT_OWN_WORDS,
                )]);
            };
            // A part only on a slot that takes one; elsewhere the words stay.
            let part = if slot.part {
                match noted_part(op, f.message, seq) {
                    Ok(part) => part,
                    Err(value) => {
                        return Some(vec![refused(
                            Effect::Note {
                                slot: slot.kind(),
                                text,
                                part: None,
                            },
                            &not_in_message(&value),
                        )]);
                    }
                }
            } else {
                None
            };
            vec![new(Effect::Note {
                slot: slot.kind(),
                text,
                part,
            })]
        }
        "wrong" => {
            let id = op.id.as_deref().map(str::trim).unwrap_or_default();
            if project_only {
                return Some(vec![refused(
                    Effect::Wrong {
                        entry_id: id.to_string(),
                        text: String::new(),
                        pauses: false,
                    },
                    ONE_PROJECT,
                )]);
            }
            let entry = f.understanding.entry(id)?;
            vec![new(Effect::Wrong {
                entry_id: entry.id.clone(),
                text: entry.text.clone(),
                pauses: pauses_checks(f.probes, &entry.id),
            })]
        }
        "leave_out" => {
            let key = op.id.as_deref().map(str::trim).unwrap_or_default();
            if project_only {
                return Some(vec![refused(
                    Effect::LeaveOut {
                        question_id: String::new(),
                        key: key.to_string(),
                        label: String::new(),
                    },
                    ONE_PROJECT,
                )]);
            }
            let question = f.understanding.question.as_ref()?;
            let item = question
                .items
                .iter()
                .find(|i| i.key == key && !i.left_out)?;
            vec![new(Effect::LeaveOut {
                question_id: question.id.clone(),
                key: item.key.clone(),
                label: item.label.clone(),
            })]
        }
        "decline_recipe" => {
            let id = op.id.as_deref().map(str::trim).unwrap_or_default();
            if project_only {
                return Some(vec![refused(
                    Effect::DeclineRecipe {
                        recipe_id: id.to_string(),
                        learned_from: String::new(),
                        approved: false,
                    },
                    ONE_PROJECT,
                )]);
            }
            let recipe = f
                .understanding
                .recipes
                .iter()
                .find(|r| r.id == id && r.live())?;
            vec![new(Effect::DeclineRecipe {
                recipe_id: recipe.id.clone(),
                learned_from: recipe.learned_from.clone(),
                approved: recipe.status == RecipeStatus::Approved,
            })]
        }
        _ => Vec::new(),
    })
}

/// Does this effect wait for the developer's click? Everything that makes
/// doppel watch or care less does (an instruction to raise less or switch a
/// watch off, dropping an instruction, stopping a focus, "nobody relies on
/// it"), and so does whatever only a click may start (an investigation or a
/// fix) or a scope only a click may widen. What comes from pasted text, or
/// answers text written outside the team, waits too. Tasks, asking again
/// and verdicts never wait: they show themselves and Undo takes them back,
/// and asking again (or leaving the web out) only lowers. Of the project
/// model, saying a note is
/// wrong always waits (it removes what doppel knows, and the model may name
/// the wrong one), a note waits like a focus, and leaving a check out never
/// does (it only takes from a question nobody answered yet). Declining
/// release steps waits when the developer had allowed them (it stops a
/// check they chose, like stopping a focus) and applies at once while they
/// were only proposed (it answers the open question).
#[must_use]
pub fn needs_confirmation(e: &Effect, f: &IngestFacts<'_>) -> bool {
    let unsure = f.pasted || f.answered_outside;
    match e {
        Effect::Wrong { .. } => true,
        Effect::DeclineRecipe { approved, .. } => *approved,
        Effect::Note { .. } => unsure,
        Effect::LeaveOut { .. } => false,
        Effect::Instruction {
            lean,
            watch,
            global_hint,
            ..
        } => *lean == Lean::Less || watch.is_some() || *global_hint || unsure,
        Effect::Unrule { .. } | Effect::Start { .. } | Effect::Unfocus { .. } => true,
        Effect::Support {
            relied_on: false, ..
        } => true,
        Effect::Focus { .. } | Effect::Promise { .. } | Effect::Support { .. } => unsure,
        Effect::Task { .. }
        | Effect::Ask { .. }
        | Effect::WebOff { .. }
        | Effect::Verdict { .. }
        | Effect::Learned { .. } => false,
    }
}
