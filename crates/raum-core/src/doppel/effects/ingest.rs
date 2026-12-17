//! A message's ingest: the ops the tool-less ingest run returned, turned
//! into effects by code. The model only classifies; what an effect holds
//! (a rule's id, a commitment, the duty a promise is about) is checked or
//! filled here, and what narrows what doppel watches waits for a click.

use std::collections::BTreeMap;
use std::fmt;

use super::{
    Effect, EffectState, Lean, MAX_EFFECTS, MessageEffect, PASTED_CHARS, PASTED_LINES, ProjectRef,
    VerdictKind, rule_text, watch_of,
};
use crate::config::{Level, WorkStage};
use crate::doppel::knowledge::{Probe, ProbeStatus};
use crate::doppel::ledger::{MAX_PROMPT_CHARS, MAX_WHY_CHARS, clip, title_key};
use crate::doppel::model::{
    DoppelItem, DoppelOp, DoppelOps, EscalationMode, MessageScope, ReplyCertainty, WorkKind,
};
use crate::doppel::secrets::redact_text;
use crate::doppel::situation::{CommitmentKind, FILES_SERVICE_ID, FocusSource, Situation};
use crate::doppel::trust::Capability;
use crate::doppel::understanding::{
    MAX_ENTRY_CHARS, Part, ScopeFrom, ScopeValue, Understanding, parse_slot,
};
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
pub const ONE_PROJECT: &str = "This is about one project: start the message with @ and its name.";
pub const NO_DATE: &str = "Not saved: I could not tell the date. Say it again with the date.";

/// A note naming `value`, which is not in the message.
#[must_use]
pub fn not_in_message(value: &str) -> String {
    format!("Not noted: `{value}` is not in your message, and I do not guess names.")
}

/// A stage the message's own words do not name.
#[must_use]
pub fn stage_not_named(stage: WorkStage) -> String {
    format!(
        "Not changed: your message does not name {}, so I left how I treat it as it was.",
        stage.work()
    )
}

/// A stage doppel at most prepares.
#[must_use]
pub fn at_most_prepared(stage: WorkStage) -> String {
    format!(
        "Not changed: {} stay with you; at most I get them ready.",
        stage.work()
    )
}

/// A stage whose pull requests doppel never merges.
#[must_use]
pub fn never_merged(stage: WorkStage) -> String {
    format!(
        "Not changed: a merge for {} can ship it, so I never merge there; at most I open the \
         pull request.",
        stage.work()
    )
}

/// A stage level the message's own words say not to do.
#[must_use]
pub(crate) fn said_not_to(stage: WorkStage) -> String {
    format!(
        "Not changed: you said not to, so I left how I treat {} as it was.",
        stage.work()
    )
}

/// A stage level asked for one piece of work.
#[must_use]
pub(crate) fn for_once(stage: WorkStage) -> String {
    format!(
        "Not changed: that reads as work for this once, so how I treat {} from now on stays \
         as it was.",
        stage.work()
    )
}

/// A stage level for every project, typed in one.
#[must_use]
pub(crate) fn say_it_for_all(stage: WorkStage) -> String {
    format!(
        "Not changed: to change how I treat {} in every project, start the message with @all.",
        stage.work()
    )
}

/// A stage level for one project, sent to all of them.
#[must_use]
pub(crate) fn say_it_in_the_project(stage: WorkStage) -> String {
    format!(
        "Not changed: your message names one project. Write it there, without @all, to change \
         how I treat {} in it.",
        stage.work()
    )
}

/// The `ask` op's `mode` that takes the web back from research doppel
/// starts on its own ([`Effect::WebOff`]).
pub const WEB_MODE: &str = "web";

/// The `kind` of a `task` or `updates` op the developer meant for every
/// project, also when they did not start the message with `@all`.
pub const EVERYWHERE: &str = "all";

/// The ops an ingest can return that change something.
const RECOGNISED: [&str; 12] = [
    "instruction",
    "unrule",
    "task",
    "updates",
    "ask",
    "stage",
    "verdict",
    "focus",
    "promise",
    "relied_on",
    "note",
    "wrong",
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
    /// The project the message was written in.
    pub project_slug: &'a str,
    pub project_name: &'a str,
    /// Every project doppel is on, where work meant for all of them goes.
    pub projects: &'a [ProjectRef],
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
    /// `wrong` may name.
    pub understanding: &'a Understanding,
    /// The project's checks: whether a `wrong` pauses any.
    pub probes: &'a [Probe],
}

impl fmt::Debug for IngestFacts<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IngestFacts")
            .field("message_seq", &self.message_seq)
            .field("scope", &self.scope)
            .field("project_slug", &self.project_slug)
            .field("project_name", &self.project_name)
            .field("projects", &self.projects.len())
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

/// Where work the developer asked for goes: the message's own project,
/// then, when they meant every project, each other one doppel is on.
fn targets(f: &IngestFacts<'_>, everywhere: bool) -> Vec<ProjectRef> {
    let mut out = vec![ProjectRef {
        slug: f.project_slug.to_string(),
        name: f.project_name.to_string(),
    }];
    if everywhere {
        out.extend(
            f.projects
                .iter()
                .filter(|p| p.slug != f.project_slug)
                .cloned(),
        );
    }
    out
}

/// The start a `task` or `updates` op asks for.
fn start_mode(op: &DoppelOp) -> Option<EscalationMode> {
    match word(op.mode.as_ref()).as_str() {
        "research" => Some(EscalationMode::Research),
        "fix" => Some(EscalationMode::Fix),
        _ => None,
    }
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
/// applies it, which may still refuse it). A verdict is only recorded.
#[must_use]
pub fn effects_from_ingest(ops: &DoppelOps, f: &IngestFacts<'_>, now_ms: u64) -> IngestResult {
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
        match effects_of(&name, op, f, now_ms) {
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
            let start = start_mode(op);
            // Meant for every project: one card in each, with its start.
            let everywhere = project_only || word(op.kind.as_ref()) == EVERYWHERE;
            let projects = targets(f, everywhere);
            if projects.len() > 1 {
                return Some(vec![new(Effect::Tasks {
                    title,
                    why,
                    prompt,
                    mode: start,
                    projects,
                })]);
            }
            let task = Effect::Task {
                title,
                why,
                prompt,
                item_id: None,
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
        "updates" => {
            let everywhere = project_only || word(op.kind.as_ref()) == EVERYWHERE;
            vec![new(Effect::Updates {
                mode: start_mode(op).unwrap_or(EscalationMode::Fix),
                projects: targets(f, everywhere),
            })]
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
        "stage" => {
            let stage = WorkStage::parse(&word(op.mode.as_ref()))?;
            let level = Level::parse(&word(op.kind.as_ref()))?;
            let effect = Effect::Stage {
                stage,
                level,
                scope: f.scope,
            };
            let words = stage_words(f, stage, level);
            // A question changes nothing: it gets its answer in words.
            if words == StageWords::Asked {
                return None;
            }
            if !stage.named_in(f.message) {
                return Some(vec![refused(effect, &stage_not_named(stage))]);
            }
            if level >= Level::Handle && !stage.can_be_handled() {
                return Some(vec![refused(effect, &at_most_prepared(stage))]);
            }
            if level == Level::Merge && !stage.can_be_merged() {
                return Some(vec![refused(effect, &never_merged(stage))]);
            }
            let note = match words {
                StageWords::Negated => Some(said_not_to(stage)),
                StageWords::OneOff => Some(for_once(stage)),
                StageWords::Everywhere => Some(say_it_for_all(stage)),
                StageWords::OneProject => Some(say_it_in_the_project(stage)),
                StageWords::Asked | StageWords::Ordered | StageWords::Unclear => None,
            };
            if let Some(note) = note {
                return Some(vec![refused(effect, &note)]);
            }
            // Telling only ever lowers, so it is taken as the model read
            // it. Anything higher is set at once only on an order in the
            // message's own words, and not in a reply about one card or
            // duty, which may mean that one alone; otherwise the exact
            // change waits for a click.
            let reply_about_one = f.answered_card.is_some() || f.about.is_some();
            if level == Level::Tell || (words == StageWords::Ordered && !reply_about_one) {
                vec![new(effect)]
            } else {
                vec![MessageEffect::new(
                    seq,
                    effect,
                    EffectState::Awaiting,
                    now_ms,
                )]
            }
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
            // Recorded for learning; no card changes (plan 20, gate G4).
            // A reply to a duty is decided on it by the caller.
            let verdict = Effect::Verdict {
                verdict,
                item_id: f.answered_card.map(|c| c.id.clone()),
                correction,
                certainty,
                duty_id: None,
            };
            vec![MessageEffect::new(
                seq,
                verdict,
                EffectState::Recorded,
                now_ms,
            )]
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
            // The model's sentence, as it wrote it: the note cites the
            // message it came from. Names and values are another matter
            // (`noted_part`): they reach commands, so only exact ones count.
            let text = text_of(op.note.as_deref(), MAX_ENTRY_CHARS);
            if text.is_empty() {
                return None;
            }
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
        _ => Vec::new(),
    })
}

/// Does this effect wait for the developer's click? Saying a note is wrong
/// always does (it removes what doppel knows, and the model may name the
/// wrong one), and so does an instruction the model read as meant for every
/// project while it was typed in one (only the developer picks the scope
/// of a standing instruction). What the developer typed themself otherwise
/// applies at once, with a receipt and Undo, also when it makes doppel do
/// less ("stop flagging X", a watch switched off, an instruction dropped,
/// "nobody relies on it"), and work they asked for starts at once, as their
/// click would: a fix, an investigation, work in every project. What comes
/// from pasted text, or answers text written outside the team, waits:
/// those words are not the developer's own orders. Tasks, asking again,
/// leaving the web out and verdicts never wait: they show themselves and
/// Undo takes them back, and asking again (or leaving the web out) only
/// lowers.
#[must_use]
pub fn needs_confirmation(e: &Effect, f: &IngestFacts<'_>) -> bool {
    let unsure = f.pasted || f.answered_outside;
    match e {
        Effect::Wrong { .. } => true,
        Effect::Instruction { global_hint, .. } => *global_hint || unsure,
        Effect::Start { .. }
        | Effect::Tasks { .. }
        | Effect::Updates { .. }
        | Effect::Note { .. }
        | Effect::Unrule { .. }
        | Effect::Focus { .. }
        | Effect::Promise { .. }
        | Effect::Support { .. }
        | Effect::Stage { .. } => unsure,
        // An outcome's confirmation is decided by `outcome::read_delegation`.
        Effect::Task { .. }
        | Effect::Ask { .. }
        | Effect::WebOff { .. }
        | Effect::Verdict { .. }
        | Effect::Learned { .. }
        | Effect::Outcome { .. } => false,
    }
}

/// How a message's own words direct the level of one stage, read by code
/// alone: the model that proposed the change does not decide what was
/// said. A stage goes higher at once only on [`StageWords::Ordered`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StageWords {
    /// A direct order: the level's own verb directs the stage's words, in
    /// the scope the message was sent to, not asked, negated, hedged,
    /// quoted or meant for one piece of work.
    Ordered,
    /// It asks how doppel works ("do you handle releases?"): nothing
    /// changes, it gets an answer.
    Asked,
    /// It says not to do what the level does ("don't merge updates").
    Negated,
    /// It is about one piece of work ("fix this failing test once").
    OneOff,
    /// Sent to one project, its words name every project.
    Everywhere,
    /// Sent to every project (`@all`), its words name one.
    OneProject,
    /// Anything else: another level's verb directs the stage, none does,
    /// or the words are hedged, quoted or a request put as a question.
    Unclear,
}

const LEVELS: [Level; 4] = [Level::Tell, Level::Prepare, Level::Handle, Level::Merge];

/// Words that direct each level, lowercase: a whole word (a plural "s"
/// allowed), with a trailing `*` any word starting so, and words that
/// follow each other joined by a space.
fn level_words(level: Level) -> &'static [&'static str] {
    match level {
        Level::Tell => &[
            "tell",
            "telling",
            "notify",
            "inform",
            "watch",
            "watching",
            "report",
            "let me know",
            "keep me posted",
        ],
        Level::Prepare => &[
            "ready",
            "prepare",
            "prepared",
            "preparing",
            "preparation",
            "prep",
        ],
        Level::Handle => &["handl*", "take care of", "take over"],
        Level::Merge => &["merg*"],
    }
}

/// Words that end a clause: what came before neither directs nor negates
/// what follows.
const CLAUSE_BREAKS: [&str; 8] = [
    "but",
    "instead",
    "rather",
    "except",
    "though",
    "although",
    "unless",
    "otherwise",
];
/// Words that negate the next level verb in their clause, as does any
/// word ending in "n't".
const NEGATORS: [&str; 16] = [
    "not", "no", "never", "stop", "stopped", "quit", "without", "nor", "neither", "avoid",
    "cannot", "dont", "wont", "cant", "doesnt", "shouldnt",
];
/// A clause starting with one of these and a subject asks.
const AUXILIARIES: [&str; 16] = [
    "do", "does", "did", "are", "is", "am", "was", "were", "have", "has", "had", "should", "shall",
    "may", "might", "must",
];
const SUBJECTS: [&str; 10] = [
    "you", "u", "i", "we", "it", "they", "doppel", "that", "this", "there",
];
const QUESTION_WORDS: [&str; 9] = [
    "what", "which", "how", "why", "when", "where", "who", "whom", "whose",
];
/// "Could you …": a request put as a question.
const POLITE: [&str; 4] = ["can", "could", "would", "will"];
/// Skipped at the start of a clause.
const FILLERS: [&str; 10] = [
    "please", "pls", "ok", "okay", "so", "hey", "and", "also", "then", "doppel",
];
/// Words that make an order uncertain, or someone else's.
const HEDGES: [&str; 18] = [
    "if",
    "whether",
    "maybe",
    "perhaps",
    "might",
    "could",
    "would",
    "wonder",
    "possibly",
    "probably",
    "think",
    "consider",
    "considering",
    "suppose",
    "said",
    "says",
    "wrote",
    "quote",
];
/// Words that tie the message to one occasion.
const ONE_OFF: [&str; 12] = [
    "this time",
    "this once",
    "for once",
    "just this",
    "just that",
    "this one",
    "that one",
    "right now",
    "one time",
    "one off",
    "today",
    "tonight",
];
/// "once" at the end of a clause, or before one of these, is for one
/// occasion; before anything else it is "once the checks pass".
const ONCE_FOR_ONE: [&str; 6] = ["more", "again", "only", "now", "for", "please"];
const DEMONSTRATIVES: [&str; 4] = ["this", "that", "these", "those"];
/// Words for every project.
const EVERY_PROJECT: [&str; 13] = [
    "everywhere",
    "globally",
    "all projects",
    "all my projects",
    "all of my projects",
    "all the projects",
    "every project",
    "each project",
    "across projects",
    "all repos",
    "all repositories",
    "every repo",
    "every repository",
];
/// "get them ready": the order starts at the verb before "ready".
const READY_VERBS: [&str; 4] = ["get", "have", "make", "keep"];
/// Words before a project's name that address it ("in shop").
const PLACES: [&str; 4] = ["in", "for", "on", "at"];

/// What a message says after a leading `@project` or `@all`, which only
/// picks where it goes ([`IngestFacts::scope`]), lowercase.
fn body(message: &str) -> String {
    let trimmed = message.trim_start();
    let body = if trimmed.starts_with('@') {
        trimmed
            .split_once(char::is_whitespace)
            .map_or("", |(_, rest)| rest)
    } else {
        trimmed
    };
    body.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'")
}

fn end_word(word: &mut String, clauses: &mut Vec<Vec<String>>) {
    let w = word.trim_matches('\'');
    if CLAUSE_BREAKS.contains(&w) {
        clauses.push(Vec::new());
    } else if !w.is_empty()
        && let Some(clause) = clauses.last_mut()
    {
        clause.push(w.to_string());
    }
    word.clear();
}

/// `body` cut into clauses of words: at punctuation, a line break, a dash
/// and [`CLAUSE_BREAKS`].
fn clauses_of(body: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = vec![Vec::new()];
    let mut word = String::new();
    for c in body.chars() {
        if c.is_alphanumeric() || c == '\'' {
            word.push(c);
            continue;
        }
        end_word(&mut word, &mut out);
        if matches!(
            c,
            ',' | '.' | ';' | ':' | '!' | '?' | '\n' | '(' | ')' | '\u{2014}' | '\u{2013}'
        ) {
            out.push(Vec::new());
        }
    }
    end_word(&mut word, &mut out);
    out.retain(|c| !c.is_empty());
    out
}

/// Whether `entry` (a lexicon entry, see [`level_words`]) starts at word
/// `at` of `clause`, and over how many words. A possessive "'s" counts as
/// the word.
fn matches_at(clause: &[String], at: usize, entry: &str) -> Option<usize> {
    let parts: Vec<&str> = entry.split(' ').collect();
    for (n, &part) in parts.iter().enumerate() {
        let token = clause.get(at + n)?.as_str();
        let token = token.strip_suffix("'s").unwrap_or(token);
        let last = n + 1 == parts.len();
        let ok = match part.strip_suffix('*') {
            Some(prefix) => token.starts_with(prefix),
            None => token == part || (last && token.strip_suffix('s') == Some(part)),
        };
        if !ok {
            return None;
        }
    }
    Some(parts.len())
}

fn any_at(clause: &[String], at: usize, entries: &[&str]) -> Option<usize> {
    entries.iter().find_map(|e| matches_at(clause, at, e))
}

fn negates(word: &str) -> bool {
    NEGATORS.contains(&word) || word.ends_with("n't")
}

/// A level verb in a clause: where its order starts, and whether a
/// negation before it in the clause turns it round.
#[derive(Debug, Clone, Copy)]
struct Verb {
    at: usize,
    level: Level,
    negated: bool,
}

fn verbs_in(clause: &[String]) -> Vec<Verb> {
    let mut out: Vec<Verb> = Vec::new();
    let mut negated = false;
    let mut at = 0;
    while at < clause.len() {
        let found = LEVELS
            .into_iter()
            .find_map(|level| any_at(clause, at, level_words(level)).map(|len| (level, len)));
        let Some((level, len)) = found else {
            negated |= negates(&clause[at]);
            at += 1;
            continue;
        };
        let start = if level == Level::Prepare && clause[at] == "ready" {
            let from = out.last().map_or(0, |v| v.at + 1).max(at.saturating_sub(4));
            (from..at)
                .rev()
                .find(|&i| READY_VERBS.contains(&clause[i].as_str()))
                .unwrap_or(at)
        } else {
            at
        };
        out.push(Verb {
            at: start,
            level,
            negated,
        });
        // "never merge or handle": the negation carries over "or".
        negated = negated && matches!(clause.get(at + len).map(String::as_str), Some("or" | "nor"));
        at += len;
    }
    out
}

/// `Some(Asked)` for a message that asks how doppel works, `Some(Unclear)`
/// for a request put as a question ("could you …"), `None` otherwise.
fn question(clauses: &[Vec<String>], marked: bool) -> Option<StageWords> {
    let mut asked = false;
    for clause in clauses {
        let mut words = clause
            .iter()
            .map(String::as_str)
            .skip_while(|w| FILLERS.contains(w));
        let (Some(first), next) = (words.next(), words.next()) else {
            continue;
        };
        if POLITE.contains(&first) && matches!(next, Some("you" | "u")) {
            return Some(StageWords::Unclear);
        }
        let aux = AUXILIARIES.contains(&first) && next.is_some_and(|n| SUBJECTS.contains(&n));
        let wh = QUESTION_WORDS.contains(&first)
            && (marked || next.is_some_and(|n| AUXILIARIES.contains(&n) || POLITE.contains(&n)));
        asked |= aux || wh;
    }
    asked.then_some(StageWords::Asked)
}

/// Whether `body` names `@name` past its start, as a whole name.
fn mentions(body: &str, name: &str) -> bool {
    let needle = format!("@{name}");
    body.match_indices(&needle).any(|(at, _)| {
        body[at + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'))
    })
}

/// Whether the words reach another scope than the one the message was
/// sent to: every project from one, or one project from `@all`.
fn other_scope(f: &IngestFacts<'_>, clauses: &[Vec<String>], body: &str) -> Option<StageWords> {
    match f.scope {
        MessageScope::Project => {
            let everywhere = mentions(body, "all")
                || clauses
                    .iter()
                    .any(|c| (0..c.len()).any(|at| any_at(c, at, &EVERY_PROJECT).is_some()));
            everywhere.then_some(StageWords::Everywhere)
        }
        MessageScope::All => {
            let names = f
                .projects
                .iter()
                .flat_map(|p| [p.name.as_str(), p.slug.as_str()])
                .chain([f.project_name, f.project_slug]);
            let named = names.map(str::to_lowercase).any(|name| {
                let words: Vec<String> = clauses_of(&name).concat();
                let addressed = !words.is_empty()
                    && clauses.iter().any(|c| {
                        c.windows(words.len() + 1)
                            .any(|w| PLACES.contains(&w[0].as_str()) && w[1..] == words[..])
                    });
                addressed || (!name.contains(char::is_whitespace) && mentions(body, &name))
            });
            named.then_some(StageWords::OneProject)
        }
    }
}

/// Where in `clause` `stage` is named, and over how many words.
fn stage_at(clause: &[String], at: usize, stage: WorkStage) -> Option<usize> {
    any_at(clause, at, stage.named_by())
}

/// Whether `clause` ties the stage to one occasion: "once" at its end,
/// "this time", "this release", "release 0.3.0", "#52".
fn one_off(clause: &[String], stage: WorkStage) -> bool {
    let word = |i: usize| clause.get(i).map(String::as_str);
    let numbered = |w: &str| {
        let mut chars = w.chars();
        match chars.next() {
            Some(c) if c.is_ascii_digit() => true,
            Some('v') => chars.next().is_some_and(|c| c.is_ascii_digit()),
            _ => false,
        }
    };
    (0..clause.len()).any(|i| {
        // "from today on" is from now on.
        let from_today = matches!(word(i), Some("today" | "tonight"))
            && i.checked_sub(1).and_then(word) == Some("from");
        let phrase = any_at(clause, i, &ONE_OFF).is_some() && !from_today;
        let once = word(i) == Some("once") && word(i + 1).is_none_or(|n| ONCE_FOR_ONE.contains(&n));
        let this = DEMONSTRATIVES.contains(&clause[i].as_str())
            && (stage_at(clause, i + 1, stage).is_some()
                || (word(i + 1).is_some_and(|w| !w.ends_with("'s"))
                    && stage_at(clause, i + 2, stage).is_some()));
        let instance = stage_at(clause, i, stage)
            .and_then(|len| word(i + len))
            .is_some_and(numbered);
        phrase || once || this || instance
    })
}

/// [`StageWords::Ordered`] when in each clause that names `stage`, the
/// level verb nearest before it (or, with none before, after it) is
/// `level`'s, and at least one such does; otherwise
/// [`StageWords::Unclear`].
fn directed(
    clauses: &[Vec<String>],
    verbs: &[Vec<Verb>],
    stage: WorkStage,
    level: Level,
) -> StageWords {
    let mut ordered = false;
    for (clause, verbs) in clauses.iter().zip(verbs) {
        for at in (0..clause.len()).filter(|&i| stage_at(clause, i, stage).is_some()) {
            let by = verbs
                .iter()
                .rev()
                .find(|v| v.at < at)
                .or_else(|| verbs.iter().find(|v| v.at > at));
            match by {
                None => {}
                Some(v) if v.level == level && !v.negated => ordered = true,
                Some(_) => return StageWords::Unclear,
            }
        }
    }
    if ordered {
        StageWords::Ordered
    } else {
        StageWords::Unclear
    }
}

/// How the message's own words direct `stage` to `level` (see
/// [`StageWords`]): a small grammar code reads, so a model's reading of a
/// question, a negation or a one-off request never raises a stage.
#[must_use]
pub(crate) fn stage_words(f: &IngestFacts<'_>, stage: WorkStage, level: Level) -> StageWords {
    let body = body(f.message);
    let clauses = clauses_of(&body);
    let marked = body.contains('?');
    let asks = question(&clauses, marked);
    if asks == Some(StageWords::Asked) {
        return StageWords::Asked;
    }
    if let Some(scope) = other_scope(f, &clauses, &body) {
        return scope;
    }
    let verbs: Vec<Vec<Verb>> = clauses.iter().map(Vec::as_slice).map(verbs_in).collect();
    if verbs
        .iter()
        .flatten()
        .any(|v| v.level == level && v.negated)
    {
        return StageWords::Negated;
    }
    if clauses.iter().any(|c| one_off(c, stage)) {
        return StageWords::OneOff;
    }
    // A request put as a question, a question mark, quoted or reported
    // words, a hedge: the change may be meant, but not as an order.
    let unsure = marked
        || asks.is_some()
        || body.contains(['"', '\u{201c}', '\u{201d}', '`'])
        || clauses
            .iter()
            .flatten()
            .any(|w| HEDGES.contains(&w.as_str()));
    if unsure {
        return StageWords::Unclear;
    }
    directed(&clauses, &verbs, stage, level)
}
