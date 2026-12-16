//! The prompts of the two runs a chat message gets: a tool-less one that
//! sorts the message into effects ([`build_ingest_prompt`], run as
//! `HeadlessMode::Digest` with [`ingest_schema`]), and a read-only one that
//! answers it ([`build_chat_prompt`], with [`chat_schema`]). The first sees
//! only the message, the doppel message it answers and what an op may name;
//! the second sees what a look sees of the project, the conversation code
//! assembled ([`super::context`]) and what code recorded for the message, and
//! can change nothing but `know` and `probe`.

use std::fmt::Write as _;

use serde_json::Value;

use super::context::{ChatContext, content_words, inside_tag, render_context};
use super::effects::{EffectState, MessageEffect, question_text, receipt_lines};
use super::model::{DoppelItem, MessageScope, ReplyCertainty, Rule};
use super::prompt::{
    MAX_HELD_BACK, MAX_PROMPT_CHARS, ObserverContext, OutsideText, clip_chars, clip_within,
    one_line, ops_schema_for, render_shared, render_situation, render_understanding,
};
use super::prompts::{as_doppel, block, fill};
use super::secrets::redact_text;
use super::situation::{CommitmentKind, FILES_SERVICE_ID, FocusSource, Situation, Support};
use super::sources::{BUILTIN_SOURCES, source_label};
use super::understanding::{Entry, LifeStage, PROVIDERS, SLOTS, Understanding, find_provider};
use crate::usage::time::{MS_PER_DAY, local_day_label};

/// The ops a message's ingest may return: the changes code knows how to
/// make, and `question` for everything that wants words.
pub const INGEST_OPS: [&str; 13] = [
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
    "question",
];
/// Each ingest op with its row of the job's table, in [`INGEST_OPS`] order.
const INGEST_ROWS: [(&str, &str); 13] = [
    ("instruction", block!(CHAT_INGEST, "op.instruction")),
    ("unrule", block!(CHAT_INGEST, "op.unrule")),
    ("task", block!(CHAT_INGEST, "op.task")),
    ("updates", block!(CHAT_INGEST, "op.updates")),
    ("ask", block!(CHAT_INGEST, "op.ask")),
    ("stage", block!(CHAT_INGEST, "op.stage")),
    ("verdict", block!(CHAT_INGEST, "op.verdict")),
    ("focus", block!(CHAT_INGEST, "op.focus")),
    ("promise", block!(CHAT_INGEST, "op.promise")),
    ("relied_on", block!(CHAT_INGEST, "op.relied_on")),
    ("note", block!(CHAT_INGEST, "op.note")),
    ("wrong", block!(CHAT_INGEST, "op.wrong")),
    ("question", block!(CHAT_INGEST, "op.question")),
];
/// The ops a chat answer may return.
pub const CHAT_OPS: [&str; 2] = ["know", "probe"];
/// The message, at most, as the ingest run reads it.
pub const INGEST_MESSAGE_CHARS: usize = 4_000;
/// The answered doppel message, at most, as the ingest run reads it.
pub const INGEST_ANSWERED_CHARS: usize = 1_500;
/// A standing instruction, at most, in the ingest prompt.
const INGEST_RULE_CHARS: usize = 240;
/// Notes on how the project works the ingest run is shown, at most.
pub const OFFERED_ENTRIES: usize = 24;
/// Of those, the notes naming a running thing, at most.
const OFFERED_PARTS: usize = 12;
/// A note's text, at most, in the ingest prompt.
const OFFERED_ENTRY_CHARS: usize = 120;

/// The ingest run's system prompt: who doppel is, then what this run does
/// (`prompts/chat_ingest.md`).
pub const INGEST_SYSTEM_PROMPT: &str = as_doppel!(block!(CHAT_INGEST, "system"));

/// The first sentence of [`chat_system_prompt`]: the identity every run
/// doppel writes as itself opens with ([`super::prompt::IDENTITY`]).
pub const CHAT_OPENING: &str = super::prompt::IDENTITY;

/// The chat answer's system prompt: who doppel is, then what this run can
/// do (`prompts/chat_reply.md`).
#[must_use]
pub fn chat_system_prompt() -> String {
    as_doppel!(block!(CHAT_REPLY, "system")).to_string()
}

/// What the ingest run is shown: the message, what it answers, and what an
/// op may name. Nothing else of the project.
#[derive(Debug, Clone)]
pub struct IngestInput<'a> {
    pub project_name: &'a str,
    pub scope: MessageScope,
    /// [`today_line`]: "Friday, 2026-12-04".
    pub today: &'a str,
    /// The message as stored (redacted).
    pub message: &'a str,
    /// doppel's message it answers, and the card that message is about.
    pub answered: Option<(&'a str, Option<&'a DoppelItem>)>,
    /// How sure raum is that it answers `answered`.
    pub certainty: Option<ReplyCertainty>,
    /// The project's standing instructions, doppel's own mutes included.
    pub rules: &'a [Rule],
    /// Watches an instruction can switch off: id, label ([`watch_choices`]).
    pub watches: &'a [(String, String)],
    /// The current aim: its text, whether they set it, the day
    /// ([`ingest_focus`]).
    pub focus: Option<(String, bool, String)>,
    /// What the project releases or runs: commitment id, line
    /// ([`offered_commitments`]).
    pub offered: &'a [(String, String)],
    /// What doppel noted about how the project works: entry id, line
    /// ([`offered_entries`]). Empty under `scope == All`.
    pub entries: &'a [(String, String)],
}

/// "Friday, 2026-12-04": today, local, as the ingest run reads it so it can
/// turn "by Friday" into a date.
#[must_use]
pub fn today_line(now_ms: u64, offset_min: i32) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
    ];
    let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let local = now.saturating_add(i64::from(offset_min) * 60_000);
    // 1970-01-01 was a Thursday.
    let weekday =
        WEEKDAYS[usize::try_from(local.div_euclid(MS_PER_DAY).rem_euclid(7)).unwrap_or(0)];
    format!("{weekday}, {}", local_day_label(now, offset_min))
}

/// The live focus as the ingest run is shown it: text, whether the
/// developer set it, and the day they did (or of its newest evidence).
#[must_use]
pub fn ingest_focus(
    situation: &Situation,
    now_ms: u64,
    offset_min: i32,
) -> Option<(String, bool, String)> {
    let focus = situation.live_focus(now_ms)?;
    let by_them = focus.set_by == FocusSource::Owner;
    let at = if by_them {
        focus.at_ms
    } else {
        focus.newest_evidence_ms()
    };
    Some((
        focus.text.clone(),
        by_them,
        local_day_label(i64::try_from(at).unwrap_or(i64::MAX), offset_min),
    ))
}

/// What the project releases or runs as code saw it, for `relied_on`: the
/// release and each observed service the developer did not say nobody
/// relies on, with its id. `service:files` is not listed here: the prompt
/// always offers it on a line of its own.
#[must_use]
pub fn offered_commitments(situation: &Situation, offset_min: i32) -> Vec<(String, String)> {
    let day = |ms: u64| local_day_label(i64::try_from(ms).unwrap_or(i64::MAX), offset_min);
    situation
        .commitments
        .iter()
        .filter(|c| !matches!(c.support, Support::Declined { .. }))
        .filter_map(|c| match c.kind {
            CommitmentKind::Release => Some((
                c.id.clone(),
                format!("{}, published {}", c.subject, day(c.at_ms)),
            )),
            CommitmentKind::Service if c.id != FILES_SERVICE_ID => Some((
                c.id.clone(),
                format!("deployments to `{}`, last on {}", c.subject, day(c.at_ms)),
            )),
            CommitmentKind::Service | CommitmentKind::Promise => None,
        })
        .collect()
}

/// How a note reads in the ingest prompt: "{stage}: {text}", its part, and
/// whether it does not apply.
fn entry_line(e: &Entry) -> String {
    let mut line = format!(
        "{}: {}",
        e.stage.label(),
        one_line(&redact_text(&e.text), OFFERED_ENTRY_CHARS)
    );
    if let Some(p) = &e.part {
        let label = find_provider(&p.provider).map_or(p.provider.as_str(), |pr| pr.label);
        let _ = write!(line, " ({label} `{}`)", p.name);
    }
    if e.absent {
        line.push_str(" (does not apply)");
    }
    line
}

/// The notes on how the project works a message may correct, for the
/// ingest run (at most [`OFFERED_ENTRIES`]): first those naming a running
/// thing (where it runs, how it is watched and releases first; at most
/// twelve), then those sharing words with the message, most shared first.
#[must_use]
pub fn offered_entries(u: &Understanding, message: &str) -> Vec<(String, String)> {
    let first = |stage: LifeStage| match stage {
        LifeStage::Deploy => 0,
        LifeStage::Observe => 1,
        LifeStage::Release => 2,
        _ => 3,
    };
    let mut parts: Vec<&Entry> = u.entries.iter().filter(|e| e.part.is_some()).collect();
    parts.sort_by_key(|e| (first(e.stage), e.stage));
    parts.truncate(OFFERED_PARTS);
    let said = content_words(message);
    let mut sharing: Vec<(usize, &Entry)> = u
        .entries
        .iter()
        .filter(|e| !parts.iter().any(|p| p.id == e.id))
        .map(|e| {
            let mut about = e.text.clone();
            if let Some(p) = &e.part {
                let _ = write!(about, " {}", p.name);
            }
            let words = content_words(&about);
            (said.iter().filter(|w| words.contains(w)).count(), e)
        })
        .filter(|(shared, _)| *shared > 0)
        .collect();
    sharing.sort_by_key(|(shared, _)| std::cmp::Reverse(*shared));
    parts
        .into_iter()
        .chain(sharing.into_iter().map(|(_, e)| e))
        .take(OFFERED_ENTRIES)
        .map(|e| (e.id.clone(), entry_line(e)))
        .collect()
}

/// The project-model sections of the ingest prompt (project scope only).
fn render_model_sections(i: &IngestInput<'_>, p: &mut String) {
    if !i.entries.is_empty() {
        p.push_str("\n# What doppel has noted about how this project works\n");
    }
    for (id, line) in i.entries {
        let _ = writeln!(p, "- [{id}] {line}");
    }
    p.push_str("\n# Where a note can go\n");
    for slot in SLOTS {
        let part = if slot.part { " (part)" } else { "" };
        let says = if slot.missing.is_empty() {
            slot.asks
        } else {
            slot.missing
        };
        let _ = writeln!(p, "- `{}`{part}: {says}", slot.kind());
    }
    let providers: Vec<String> = PROVIDERS
        .iter()
        .map(|pr| format!("`{}` ({})", pr.key, pr.label))
        .collect();
    let _ = writeln!(p, "Providers for a part: {}", providers.join(", "));
}

/// The watches an instruction can switch off, with what they are called:
/// every built-in, then `extra` (the project's own `custom.` and
/// `routine.` ids).
#[must_use]
pub fn watch_choices(extra: impl IntoIterator<Item = String>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = BUILTIN_SOURCES
        .iter()
        .map(|s| (s.id.to_string(), s.label.to_string()))
        .collect();
    for id in extra {
        if !out.iter().any(|(known, _)| *known == id) {
            let label = source_label(&id);
            out.push((id, label));
        }
    }
    out
}

/// The prompt of a message's ingest run (plan 50 §3.3).
#[must_use]
pub fn build_ingest_prompt(i: &IngestInput<'_>) -> String {
    let mut p = String::with_capacity(6 * 1024);
    let to = match i.scope {
        MessageScope::Project => format!("for the project \"{}\"", i.project_name),
        MessageScope::All => "for all their projects".to_string(),
    };
    let message = clip_chars(redact_text(i.message).trim(), INGEST_MESSAGE_CHARS);
    let _ = write!(
        p,
        "# The message\nToday is {}.\nThe developer wrote this to doppel {to}:\n<message>\n{}\n\
         </message>\n",
        i.today,
        inside_tag(&message, "message")
    );

    if let Some((text, card)) = i.answered {
        p.push_str("\n# The doppel message it answers\n");
        p.push_str(if i.certainty == Some(ReplyCertainty::Explicit) {
            "They chose Reply on it.\n"
        } else {
            "They did not say; it is the last thing doppel wrote before it, so it is probably \
             the one.\n"
        });
        let mut answered = clip_chars(redact_text(text).trim(), INGEST_ANSWERED_CHARS);
        if let Some(card) = card {
            let _ = write!(
                answered,
                "\nCard: {}\nWhy: {}",
                one_line(&redact_text(&card.title), 200),
                one_line(&redact_text(&card.why), 400)
            );
        }
        // A reply to a card's bubble has only the card.
        let _ = writeln!(
            p,
            "<answered>\n{}\n</answered>",
            inside_tag(answered.trim_start(), "answered")
        );
    }

    if !i.rules.is_empty() {
        p.push_str("\n# Their standing instructions\n");
    }
    for rule in i.rules {
        let watch = rule
            .watch
            .as_deref()
            .map(|w| format!(" (switches off `{w}`)"))
            .unwrap_or_default();
        let learned = if rule.learned {
            " (doppel set this itself after they ignored those reports)"
        } else {
            ""
        };
        let _ = writeln!(
            p,
            "- [{}] {}{watch}{learned}",
            rule.id,
            one_line(&redact_text(&rule.text), INGEST_RULE_CHARS)
        );
    }

    let watches: Vec<String> = i
        .watches
        .iter()
        .map(|(id, label)| format!("{id} ({label})"))
        .collect();
    if !watches.is_empty() {
        let _ = writeln!(
            p,
            "\n# Watches an instruction can switch off\n{}",
            watches.join(", ")
        );
    }

    match &i.focus {
        Some((text, true, date)) => {
            let _ = writeln!(
                p,
                "\n# What doppel has as their current aim in this project\n\"{text}\" (they told \
                 doppel on {date})"
            );
        }
        Some((text, false, _)) => {
            let _ = writeln!(
                p,
                "\n# What doppel has as their current aim in this project\n\"{text}\" (doppel's \
                 guess from their recent work)"
            );
        }
        None => {}
    }

    p.push_str("\n# What this project releases or runs, as doppel saw it\n");
    for (id, line) in i.offered {
        let _ = writeln!(p, "- [{id}] {line}");
    }
    let _ = writeln!(
        p,
        "- [{FILES_SERVICE_ID}] It runs somewhere people use it, though doppel saw no deployment"
    );

    if i.scope == MessageScope::Project {
        render_model_sections(i, &mut p);
    }

    // The job last, so it is read right before the answer.
    let _ = writeln!(
        p,
        "\n{}",
        fill(
            block!(CHAT_INGEST, "job"),
            &[("ops", &ingest_rows(i).join("\n"))]
        )
    );
    p
}

/// The rows of the ingest job's table: an op that names a section of the
/// prompt is offered only when that section is there (the standing
/// instructions for `unrule`, the answered message for `verdict`, where a
/// note can go for `note`, what doppel noted for `wrong`). Code still
/// refuses such an op without its target; this only keeps the table to
/// what the prompt shows.
fn ingest_rows(i: &IngestInput<'_>) -> Vec<&'static str> {
    let project = i.scope == MessageScope::Project;
    INGEST_ROWS
        .iter()
        .filter(|(op, _)| match *op {
            "unrule" => !i.rules.is_empty(),
            "verdict" => i.answered.is_some(),
            "note" => project,
            "wrong" => project && !i.entries.is_empty(),
            _ => true,
        })
        .map(|(_, row)| *row)
        .collect()
}

/// The ingest run's answer: only [`INGEST_OPS`], and `due` for a focus or
/// a promise.
#[must_use]
pub fn ingest_schema() -> Value {
    ops_schema_for(&INGEST_OPS, &["due"])
}

/// The chat answer's ops: only [`CHAT_OPS`].
#[must_use]
pub fn chat_schema() -> Value {
    ops_schema_for(&CHAT_OPS, &[])
}

/// What code recorded for the message, as the answering run is told: the
/// receipt's lines, and each question with " (waiting for their click)".
#[must_use]
pub fn recorded_lines(
    effects: &[MessageEffect],
    project: &str,
    title_of: impl Fn(&str) -> Option<String>,
    offset_min: i32,
) -> Vec<String> {
    let (waiting, rest): (Vec<MessageEffect>, Vec<MessageEffect>) = effects
        .iter()
        .cloned()
        .partition(|e| e.state == EffectState::Awaiting);
    let mut lines = receipt_lines(&rest, project, &title_of, offset_min);
    for e in &waiting {
        lines.push(format!(
            "{} (waiting for their click)",
            question_text(e, project, &title_of, offset_min)
        ));
    }
    lines
}

/// The prompt of a chat answer (plan 50 §3.3). `base` is what a look gets
/// of the project (its `situation` and `understanding` lines included),
/// with no journal and no thread: the conversation is `ctx`. `recorded`
/// is [`recorded_lines`]; `held_back` is [`super::prompt::held_back`], at
/// most [`MAX_HELD_BACK`] shown. Whatever is too long loses the shared
/// part's end; where the project stands, the conversation, what was
/// recorded and the job are never cut.
#[must_use]
pub fn build_chat_prompt(
    base: &ObserverContext<'_>,
    ctx: &ChatContext,
    scope: MessageScope,
    recorded: &[String],
    held_back: &[String],
) -> String {
    let mut head = String::with_capacity(8 * 1024);
    let _ = writeln!(
        head,
        "# Project\n{} — {}\n",
        base.project_name, base.project_root
    );
    // A chat answer may keep only `know` and `probe`, weighed by its
    // service from what it was shown: it sees cards from outside text as
    // they are.
    let _ = render_shared(&mut head, base, OutsideText::Shown);

    let mut middle = String::new();
    let allowed = if base.on_its_own.is_empty() {
        "nothing".to_string()
    } else {
        base.on_its_own.join(", ")
    };
    let _ = writeln!(
        middle,
        "\n{}\n",
        fill(block!(CHAT_REPLY, "on_its_own"), &[("allowed", &allowed)])
    );
    if !base.situation.is_empty() {
        middle.push_str(&render_situation(base.situation));
        middle.push('\n');
    }
    if !base.understanding.is_empty() {
        middle.push_str(&render_understanding(base.understanding));
        middle.push('\n');
    }
    if !held_back.is_empty() {
        middle.push_str(
            "# Reported but held back (categories doppel stopped raising on its own; still \
             watched)\n",
        );
        for line in held_back.iter().take(MAX_HELD_BACK) {
            let _ = writeln!(middle, "- {}", one_line(&redact_text(line), 300));
        }
        middle.push('\n');
    }
    if !base.follows.owed.is_empty() {
        middle.push_str("# What is owed in this project\n");
        for line in base.follows.owed {
            let _ = writeln!(middle, "{}", one_line(&redact_text(line), 300));
        }
        middle.push('\n');
    }

    let mut tail = String::new();
    render_context(ctx, &mut tail);
    tail.push_str("\n# Recorded for this message\n");
    if recorded.is_empty() {
        tail.push_str("(nothing)\n");
    }
    for line in recorded {
        let _ = writeln!(tail, "- {}", one_line(line, 600));
    }
    let to = match scope {
        MessageScope::Project => base.project_name.to_string(),
        MessageScope::All => "all their projects".to_string(),
    };
    let ops = format!(
        "{}\n{}",
        block!(CHAT_REPLY, "ops.know"),
        block!(CHAT_REPLY, "ops.probe")
    );
    let _ = writeln!(
        tail,
        "\n{}",
        fill(
            block!(CHAT_REPLY, "job"),
            &[
                ("seq", &ctx.addressed.seq.to_string()),
                ("to", &to),
                ("ops", &ops),
            ]
        )
    );

    let fixed = middle.chars().count() + tail.chars().count();
    let mut p = clip_within(&head, MAX_PROMPT_CHARS.saturating_sub(fixed));
    p.push_str(&middle);
    p.push_str(&tail);
    p
}

#[cfg(test)]
mod tests;
