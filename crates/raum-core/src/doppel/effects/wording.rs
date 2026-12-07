//! What the chat says about an effect: the receipt line, the question an
//! awaiting effect asks, its buttons, what the answered question says, and
//! its Undo. Made from the stored effect only (and a card's current title),
//! never from the model's reply.

use super::{
    CHANGED_SINCE, Choice, Effect, EffectChoice, EffectState, EffectView, MessageEffect,
    VerdictKind, closes, doing, failed_line,
};
use crate::doppel::model::{EscalationMode, MessageScope};
use crate::doppel::situation::{FILES_SERVICE_ID, RELEASE_ID};
use crate::doppel::sources::source_label;
use crate::doppel::trust::Capability;
use crate::doppel::understanding::{Part, find_provider};
use crate::usage::time::local_day_label;

use super::apply::slot_missing;

/// The one line a message whose only effects are recorded verdicts gets.
pub const NOTED: &str = "Noted.";

/// How the chat names what it is talking about.
#[derive(Debug, Clone, Copy)]
pub struct Wording<'a, F: Fn(&str) -> Option<String>> {
    /// The project's display name.
    pub project: &'a str,
    /// A card's current title.
    pub title_of: &'a F,
    /// The local UTC offset, in minutes, for dates.
    pub offset_min: i32,
}

impl<F: Fn(&str) -> Option<String>> Wording<'_, F> {
    fn date(&self, ms: u64) -> String {
        local_day_label(i64::try_from(ms).unwrap_or(i64::MAX), self.offset_min)
    }

    fn title(&self, item_id: Option<&str>) -> String {
        item_id
            .and_then(self.title_of)
            .unwrap_or_else(|| "this card".to_string())
    }

    /// The project, or all of them.
    fn place(&self, scope: MessageScope) -> String {
        match scope {
            MessageScope::All => "all projects".to_string(),
            MessageScope::Project => self.project.to_string(),
        }
    }
}

/// What doing it on its own is, after "let it".
fn verb(capability: Capability) -> &'static str {
    match capability {
        Capability::Research => "investigate",
        Capability::Fix => "start fixes",
        Capability::Observe => "run health checks",
    }
}

/// " (Sentry project `web`)": a noted part as the receipt names it.
fn part_suffix(part: Option<&Part>) -> String {
    part.map(|p| {
        let label = find_provider(&p.provider).map_or(p.provider.as_str(), |pr| pr.label);
        format!(" ({label} `{}`)", p.name)
    })
    .unwrap_or_default()
}

/// What people rely on, as the receipt names it.
enum Supported<'a> {
    Release(&'a str),
    Service(&'a str),
    Files,
}

fn supported<'a>(commitment_id: &str, subject: &'a str) -> Supported<'a> {
    if commitment_id == FILES_SERVICE_ID {
        Supported::Files
    } else if commitment_id == RELEASE_ID {
        Supported::Release(subject)
    } else {
        Supported::Service(subject)
    }
}

/// The receipt line of an applied effect; `None` when it says nothing
/// itself (a `Start`, a `Learned` mute, a recorded verdict).
fn applied_line<F: Fn(&str) -> Option<String>>(
    e: &MessageEffect,
    w: &Wording<'_, F>,
) -> Option<String> {
    Some(match &e.effect {
        Effect::Instruction {
            text,
            scope,
            watch: Some(watch),
            ..
        } => format!(
            "Stopped watching {} in {}: \"{text}\"",
            source_label(watch),
            w.place(*scope)
        ),
        Effect::Instruction { text, scope, .. } => match scope {
            MessageScope::All => format!("Noted for all projects: \"{text}\""),
            MessageScope::Project => format!("Noted for {}: \"{text}\"", w.project),
        },
        Effect::Unrule { text, .. } => format!("Dropped: \"{text}\""),
        Effect::Task { title, item_id, .. } => format!(
            "Added a card: {}",
            item_id
                .as_deref()
                .and_then(w.title_of)
                .unwrap_or_else(|| title.clone())
        ),
        Effect::Ask { capability, scope } => {
            let place = w.place(*scope);
            if e.before.is_some() {
                format!("I'll ask before {} in {place} again.", doing(*capability))
            } else {
                format!("I already ask before {} in {place}.", doing(*capability))
            }
        }
        Effect::WebOff { scope } => {
            let place = w.place(*scope);
            if e.before.is_some() {
                format!(
                    "I won't search the web on my own in {place}. Investigations you start \
                     still can."
                )
            } else {
                format!("I already don't search the web on my own in {place}.")
            }
        }
        Effect::Verdict {
            verdict,
            duty_id: Some(_),
            ..
        } => match verdict {
            VerdictKind::Agreed => "Noted: it stands as you agreed.".to_string(),
            VerdictKind::Wrong => "doppel looks at it again, with what you said.".to_string(),
            VerdictKind::NotWanted => "Dropped, as you said.".to_string(),
            VerdictKind::AlreadyHandled => "Marked done: handled by you.".to_string(),
            VerdictKind::Corrected => "Noted your words in its place.".to_string(),
        },
        Effect::Verdict {
            verdict, item_id, ..
        } => {
            let title = w.title(item_id.as_deref());
            match verdict {
                VerdictKind::Agreed => format!("Noted: \"{title}\" stays open."),
                VerdictKind::Wrong => format!("Closed as wrong: {title}"),
                VerdictKind::NotWanted => format!("Closed: {title}"),
                VerdictKind::AlreadyHandled => format!("Marked done: {title}"),
                VerdictKind::Corrected => format!("Added your correction to \"{title}\"."),
            }
        }
        Effect::Focus { text, due_ms, .. } => match due_ms {
            Some(due) => format!(
                "Noted: you are working toward \"{text}\". By {}.",
                w.date(*due)
            ),
            None => format!("Noted: you are working toward \"{text}\"."),
        },
        Effect::Unfocus { text, .. } => {
            format!("Noted: you are no longer working toward \"{text}\".")
        }
        Effect::Promise { text, due_ms, .. } => {
            format!("Noted: you promised \"{text}\" by {}.", w.date(*due_ms))
        }
        Effect::Support {
            commitment_id,
            subject,
            relied_on: true,
        } => match supported(commitment_id, subject) {
            Supported::Release(tag) => {
                format!("Noted: people rely on {tag}. Problems in released versions come first.")
            }
            Supported::Service(env) => {
                format!("Noted: people use what runs on {env}. Keeping it running comes first.")
            }
            Supported::Files => {
                "Noted: it runs somewhere people use it. Keeping it running comes first."
                    .to_string()
            }
        },
        Effect::Support {
            commitment_id,
            subject,
            relied_on: false,
        } => match supported(commitment_id, subject) {
            Supported::Files => "Noted: it does not run anywhere people use yet.".to_string(),
            _ => format!("Noted: nobody relies on {subject} yet."),
        },
        Effect::LeaveOut { label, .. } => {
            format!("Left out of the checks I asked about: {label}.")
        }
        Effect::DeclineRecipe { learned_from, .. } => {
            format!("I will not check releases against the steps from {learned_from}.")
        }
        Effect::Note { slot, text, part } => format!(
            "Noted for {}, {}: \"{text}\"{}",
            w.project,
            slot_missing(slot),
            part_suffix(part.as_ref())
        ),
        Effect::Wrong { text, pauses, .. } => {
            if *pauses {
                format!(
                    "Forgot: \"{text}\" The checks built from it are paused; Undo resumes them."
                )
            } else {
                format!("Forgot: \"{text}\"")
            }
        }
        Effect::Start { .. } | Effect::Learned { .. } => return None,
    })
}

/// The receipt: one line per effect, from what was stored, in turn order.
/// Applied effects say what they changed, refused and failed ones why not;
/// awaiting effects have their own question row and declined, undone and
/// recorded ones say nothing, except that a message whose only effects are
/// recorded verdicts gets "Noted.". The same line is said once.
#[must_use]
pub fn receipt_lines(
    effects: &[MessageEffect],
    project: &str,
    title_of: impl Fn(&str) -> Option<String>,
    offset_min: i32,
) -> Vec<String> {
    let w = Wording {
        project,
        title_of: &title_of,
        offset_min,
    };
    let mut lines: Vec<String> = Vec::new();
    for e in effects {
        // A write that settled only some of its places says which it left.
        if e.state == EffectState::Applied
            && let Some(line) = applied_line(e, &w)
            && !lines.contains(&line)
        {
            lines.push(line);
        }
        let line = match e.state {
            EffectState::Applied => e.note.clone(),
            EffectState::Refused => e.note.clone(),
            EffectState::Failed => Some(match e.note.as_deref() {
                Some(CHANGED_SINCE) => CHANGED_SINCE.to_string(),
                note => failed_line(note.unwrap_or("unknown error")),
            }),
            _ => None,
        };
        if let Some(line) = line
            && !lines.contains(&line)
        {
            lines.push(line);
        }
    }
    let only_recorded = !effects.is_empty()
        && effects.iter().all(|e| {
            e.state == EffectState::Recorded && matches!(e.effect, Effect::Verdict { .. })
        });
    if lines.is_empty() && only_recorded {
        lines.push(NOTED.to_string());
    }
    lines
}

/// What an effect that waits for a click asks. Any other effect gets its
/// receipt line.
#[must_use]
pub fn question_text(
    e: &MessageEffect,
    project: &str,
    title_of: impl Fn(&str) -> Option<String>,
    offset_min: i32,
) -> String {
    let w = Wording {
        project,
        title_of: &title_of,
        offset_min,
    };
    question(e, &w).unwrap_or_else(|| line_of(e, &w))
}

fn question<F: Fn(&str) -> Option<String>>(
    e: &MessageEffect,
    w: &Wording<'_, F>,
) -> Option<String> {
    Some(match &e.effect {
        Effect::Instruction {
            text,
            watch,
            scope,
            global_hint,
            ..
        } => {
            let place = w.place(*scope);
            // Still the question it asked once "All projects" widened it.
            if *global_hint {
                format!(
                    "For {} only, or for all your projects? \"{text}\"",
                    w.project
                )
            } else if let Some(watch) = watch {
                format!(
                    "Stop watching {} in {place}? \"{text}\"",
                    source_label(watch)
                )
            } else {
                format!("Keep this as an instruction for {place}? \"{text}\"")
            }
        }
        Effect::Unrule { text, .. } => format!("Drop this instruction? \"{text}\""),
        Effect::Start { item_id, mode } => {
            let title = w.title(Some(item_id.as_str()).filter(|id| !id.is_empty()));
            match mode {
                EscalationMode::Research => {
                    format!("Start an investigation of \"{title}\" now? It runs read-only.")
                }
                EscalationMode::Fix => format!(
                    "Start a fix for \"{title}\" in a new worktree now? \
                     Nothing is published before raum's review passes."
                ),
            }
        }
        Effect::Focus { text, .. } => format!("Note that you are working toward \"{text}\"?"),
        Effect::Unfocus { text, .. } => {
            format!("Stop treating \"{text}\" as what you are working toward?")
        }
        Effect::Promise { text, due_ms, .. } => {
            format!("Note that you promised \"{text}\" by {}?", w.date(*due_ms))
        }
        Effect::Support {
            commitment_id,
            subject,
            relied_on: true,
        } => match supported(commitment_id, subject) {
            Supported::Release(tag) => format!("Note that people rely on {tag}?"),
            Supported::Service(env) => format!("Note that people use what runs on {env}?"),
            Supported::Files => "Note that it runs somewhere people use it?".to_string(),
        },
        Effect::Support {
            commitment_id,
            subject,
            relied_on: false,
        } => match supported(commitment_id, subject) {
            Supported::Files => "Note that it does not run anywhere people use yet?".to_string(),
            _ => format!(
                "Note that nobody relies on {subject} yet? \
                 Problems in it would then wait behind other work."
            ),
        },
        Effect::Note { slot, text, part } => format!(
            "Note for {}, {}: \"{text}\"{}?",
            w.project,
            slot_missing(slot),
            part_suffix(part.as_ref())
        ),
        Effect::Wrong { text, pauses, .. } => {
            let mut q = format!(
                "Forget this from how I understand {}? \"{text}\"",
                w.project
            );
            if *pauses {
                q.push_str(" The checks built from it would pause.");
            }
            q
        }
        Effect::DeclineRecipe {
            learned_from,
            approved: true,
            ..
        } => format!("Stop checking releases against the steps you approved from {learned_from}?"),
        Effect::DeclineRecipe { .. } => return None,
        Effect::Task { .. }
        | Effect::Ask { .. }
        | Effect::WebOff { .. }
        | Effect::Verdict { .. }
        | Effect::Learned { .. }
        | Effect::LeaveOut { .. } => return None,
    })
}

/// The line one effect shows on its own (the receipt line for its state).
fn line_of<F: Fn(&str) -> Option<String>>(e: &MessageEffect, w: &Wording<'_, F>) -> String {
    receipt_lines(std::slice::from_ref(e), w.project, w.title_of, w.offset_min)
        .into_iter()
        .next()
        .or_else(|| applied_line(e, w))
        .unwrap_or_default()
}

/// The buttons under an awaiting effect's question; none for any other.
#[must_use]
pub fn choices(e: &MessageEffect, project_name: &str) -> Vec<EffectChoice> {
    if e.state != EffectState::Awaiting {
        return Vec::new();
    }
    let pair = |accept: &str, decline: &str| {
        vec![
            EffectChoice {
                choice: Choice::Accept,
                label: accept.to_string(),
            },
            EffectChoice {
                choice: Choice::Decline,
                label: decline.to_string(),
            },
        ]
    };
    match &e.effect {
        Effect::Instruction {
            global_hint: true,
            scope: MessageScope::Project,
            ..
        } => vec![
            EffectChoice {
                choice: Choice::Accept,
                label: format!("Only {project_name}"),
            },
            EffectChoice {
                choice: Choice::AcceptAll,
                label: "All projects".to_string(),
            },
            EffectChoice {
                choice: Choice::Decline,
                label: "Don't".to_string(),
            },
        ],
        Effect::Instruction { watch: Some(_), .. } => pair("Stop watching", "Keep watching"),
        Effect::Instruction { .. } => pair("Keep it", "Don't"),
        Effect::Unrule { .. } => pair("Drop it", "Keep it"),
        Effect::Start {
            mode: EscalationMode::Research,
            ..
        } => pair("Investigate", "Not now"),
        Effect::Start {
            mode: EscalationMode::Fix,
            ..
        } => pair("Fix it", "Not now"),
        Effect::Unfocus { .. } => pair("Stop", "Keep it"),
        Effect::Focus { .. }
        | Effect::Promise { .. }
        | Effect::Support { .. }
        | Effect::Note { .. } => pair("Note it", "Don't"),
        Effect::Wrong { .. } => pair("Forget it", "Keep it"),
        Effect::DeclineRecipe { approved: true, .. } => pair("Stop", "Keep checking"),
        Effect::DeclineRecipe { .. } => Vec::new(),
        Effect::Task { .. }
        | Effect::Ask { .. }
        | Effect::WebOff { .. }
        | Effect::Verdict { .. }
        | Effect::Learned { .. }
        | Effect::LeaveOut { .. } => Vec::new(),
    }
}

/// What Undo of an applied effect is called; `None` when there is nothing
/// to undo (it changed nothing, or started a run).
fn undo_label<F: Fn(&str) -> Option<String>>(
    e: &MessageEffect,
    w: &Wording<'_, F>,
) -> Option<String> {
    if e.state != EffectState::Applied || e.before == e.after {
        return None;
    }
    Some(match &e.effect {
        Effect::Instruction { text, .. } => format!("Undo: forget \"{text}\""),
        Effect::Unrule { text, .. } => format!("Undo: bring back \"{text}\""),
        Effect::Task { .. } => "Undo: remove the card".to_string(),
        Effect::Ask { capability, .. } => {
            format!("Undo: let it {} on its own again", verb(*capability))
        }
        Effect::WebOff { .. } => "Undo: let it search the web on its own again".to_string(),
        Effect::Verdict {
            verdict, item_id, ..
        } => match verdict {
            v if closes(*v) => format!("Undo: reopen \"{}\"", w.title(item_id.as_deref())),
            VerdictKind::Corrected => "Undo: remove the correction".to_string(),
            _ => "Undo: take that back".to_string(),
        },
        Effect::Learned { watch, .. } => format!("Undo: keep raising {}", source_label(watch)),
        Effect::Focus { .. } => "Undo: forget this aim".to_string(),
        Effect::Unfocus { text, .. } => format!("Undo: keep working toward \"{text}\""),
        Effect::Promise { .. } => "Undo: forget this promise".to_string(),
        Effect::Support {
            commitment_id,
            subject,
            ..
        } => match supported(commitment_id, subject) {
            Supported::Files => "Undo: forget what you said about where it runs".to_string(),
            _ => format!("Undo: forget what you said about {subject}"),
        },
        Effect::LeaveOut { label, .. } => format!("Undo: ask about {label} again"),
        Effect::Note { text, .. } => format!("Undo: forget \"{text}\""),
        Effect::Wrong { text, .. } => format!("Undo: bring back \"{text}\""),
        Effect::DeclineRecipe { learned_from, .. } => {
            format!("Undo: bring back the release steps from {learned_from}")
        }
        Effect::Start { .. } => return None,
    })
}

/// What an answered question says under it.
fn outcome(e: &MessageEffect) -> Option<String> {
    let start = matches!(e.effect, Effect::Start { .. });
    let everywhere = matches!(
        e.effect,
        Effect::Instruction {
            scope: MessageScope::All,
            ..
        } | Effect::Unrule {
            scope: MessageScope::All,
            ..
        }
    );
    Some(match e.state {
        EffectState::Awaiting => return None,
        EffectState::Undone => "Undone.".to_string(),
        _ if !e.asked => return None,
        EffectState::Applied if start => "Started.".to_string(),
        EffectState::Applied if everywhere => "Saved for all projects.".to_string(),
        EffectState::Applied | EffectState::Recorded => "Saved.".to_string(),
        EffectState::Declined if start => "Not now.".to_string(),
        EffectState::Declined => "Not saved.".to_string(),
        EffectState::Refused => e.note.clone().unwrap_or_else(|| "Not saved.".to_string()),
        EffectState::Failed if start => match e.note.as_deref() {
            Some(why) => format!("It did not start ({why})."),
            None => "It did not start.".to_string(),
        },
        EffectState::Failed => match e.note.as_deref() {
            Some(CHANGED_SINCE) => CHANGED_SINCE.to_string(),
            note => failed_line(note.unwrap_or("unknown error")),
        },
    })
}

/// The effect as the UI shows it: its line (the question for one that
/// asked), the buttons while it waits, what the answer did, and its Undo.
#[must_use]
pub fn view(
    e: &MessageEffect,
    project_name: &str,
    title_of: impl Fn(&str) -> Option<String>,
    offset_min: i32,
) -> EffectView {
    let w = Wording {
        project: project_name,
        title_of: &title_of,
        offset_min,
    };
    let line = if e.asked || e.state == EffectState::Awaiting {
        question(e, &w).unwrap_or_else(|| line_of(e, &w))
    } else {
        line_of(e, &w)
    };
    EffectView {
        id: e.id,
        message_seq: e.message_seq,
        ord: e.ord,
        kind: e.effect.kind_name(),
        state: e.state,
        receipt_seq: e.receipt_seq,
        item_id: e.effect.item_id().map(str::to_string),
        line,
        choices: choices(e, project_name),
        undo_label: undo_label(e, &w),
        outcome: outcome(e),
    }
}
