//! What the chat says about an effect: the receipt line, the question an
//! awaiting effect asks, its buttons, what the answered question says, and
//! its Undo. Made from the stored effect only (and a card's current title),
//! never from the model's reply.

use super::{
    CHANGED_SINCE, Choice, Effect, EffectChoice, EffectState, EffectView, MessageEffect,
    ProjectRef, VerdictKind, doing, failed_line,
};
use crate::config::Level;
use crate::doppel::model::{EscalationMode, MessageScope};
use crate::doppel::outcome::deadline_label;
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

/// The projects by name: "shop", "shop and web", "shop, web and api".
fn project_names(projects: &[ProjectRef]) -> String {
    let mut names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
    match names.len() {
        0 => String::new(),
        1 => names[0].to_string(),
        n => {
            let last = names.remove(n - 1);
            format!("{} and {last}", names.join(", "))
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
/// itself (a `Learned` mute, a recorded verdict). Work that starts after
/// the commit says it is starting; what started where is said by each
/// project's own line once it did.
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
        Effect::Start { item_id, mode } => {
            let title = w.title(Some(item_id.as_str()).filter(|id| !id.is_empty()));
            match mode {
                EscalationMode::Research => {
                    format!("Asking a stronger agent to look into \"{title}\".")
                }
                EscalationMode::Fix => {
                    format!("Starting a fix for \"{title}\" in a new worktree.")
                }
            }
        }
        Effect::Tasks {
            title,
            mode,
            projects,
            ..
        } => {
            let names = project_names(projects);
            match mode {
                Some(EscalationMode::Fix) => {
                    format!("Starting a fix for \"{title}\" in {names}, each in a new worktree.")
                }
                Some(EscalationMode::Research) => {
                    format!("Asking a stronger agent to look into \"{title}\" in {names}.")
                }
                None => format!("Adding a card in {names}: {title}"),
            }
        }
        Effect::Updates { mode, projects } => {
            let names = project_names(projects);
            match mode {
                EscalationMode::Fix => format!(
                    "Starting a fix for each dependency update that waits for one in {names}."
                ),
                EscalationMode::Research => format!(
                    "Asking a stronger agent to look into the dependency updates that wait \
                     for one in {names}."
                ),
            }
        }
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
        Effect::Stage {
            stage,
            level,
            scope,
        } => {
            let place = w.place(*scope);
            let work = stage.work();
            if e.before.is_none() {
                format!("That is already how I treat {work} in {place}.")
            } else {
                match level {
                    Level::Tell => format!("From now on I only tell you about {work} in {place}."),
                    Level::Prepare => {
                        format!("From now on I get {work} ready in {place}, and you make the call.")
                    }
                    Level::Handle => format!(
                        "From now on I handle {work} in {place} up to the pull request, and you merge it."
                    ),
                    Level::Merge => format!(
                        "From now on I handle {work} in {place} and merge my fix once its checks pass."
                    ),
                }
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
        Effect::Focus { text, due_ms, .. } => match due_ms {
            Some(due) => format!(
                "Noted: you are working toward \"{text}\". By {}.",
                w.date(*due)
            ),
            None => format!("Noted: you are working toward \"{text}\"."),
        },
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
        // An outcome's receipt is its note, made by code from the record.
        Effect::Learned { .. } | Effect::Verdict { .. } | Effect::Outcome { .. } => return None,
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
        Effect::Tasks {
            title,
            mode,
            projects,
            ..
        } => {
            let names = project_names(projects);
            match mode {
                Some(EscalationMode::Fix) => {
                    format!("Start a fix for \"{title}\" in {names}, each in a new worktree?")
                }
                Some(EscalationMode::Research) => {
                    format!("Start an investigation of \"{title}\" in {names}? It runs read-only.")
                }
                None => format!("Add a card in {names}: \"{title}\"?"),
            }
        }
        Effect::Updates { mode, projects } => {
            let names = project_names(projects);
            match mode {
                EscalationMode::Fix => {
                    format!("Start a fix for each dependency update that waits for one in {names}?")
                }
                EscalationMode::Research => format!(
                    "Start investigations of the dependency updates in {names}? They run \
                     read-only."
                ),
            }
        }
        Effect::Focus { text, .. } => format!("Note that you are working toward \"{text}\"?"),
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
        Effect::Stage {
            stage,
            level,
            scope,
        } => {
            let place = w.place(*scope);
            let work = stage.work();
            match level {
                Level::Tell => format!("Only tell you about {work} in {place}?"),
                Level::Prepare => {
                    format!("Get {work} ready in {place}, and leave the call to you?")
                }
                Level::Handle => {
                    format!(
                        "Handle {work} in {place} up to the pull request, and leave the merge to you?"
                    )
                }
                Level::Merge => {
                    format!("Handle {work} in {place} and merge my fix once its checks pass?")
                }
            }
        }
        Effect::Outcome { terms, .. } => {
            // The day as it was said, labelled in its own year.
            let by = terms.due.as_ref().map_or_else(String::new, |d| {
                format!(" by {} (end of day)", deadline_label(d, d.due_ms))
            });
            format!(
                "Should I get {} {} ready for release{by}? I stop at ready: merging it, \
                 tagging and publishing stay with you.",
                terms.project_name, terms.version
            )
        }
        Effect::Task { .. }
        | Effect::Ask { .. }
        | Effect::WebOff { .. }
        | Effect::Verdict { .. }
        | Effect::Learned { .. } => return None,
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
        }
        | Effect::Tasks {
            mode: Some(EscalationMode::Research),
            ..
        }
        | Effect::Updates {
            mode: EscalationMode::Research,
            ..
        } => pair("Investigate", "Not now"),
        Effect::Start {
            mode: EscalationMode::Fix,
            ..
        }
        | Effect::Tasks {
            mode: Some(EscalationMode::Fix),
            ..
        }
        | Effect::Updates {
            mode: EscalationMode::Fix,
            ..
        } => pair("Fix it", "Not now"),
        Effect::Tasks { mode: None, .. } => pair("Add them", "Don't"),
        Effect::Focus { .. }
        | Effect::Promise { .. }
        | Effect::Support { .. }
        | Effect::Note { .. } => pair("Note it", "Don't"),
        Effect::Wrong { .. } => pair("Forget it", "Keep it"),
        Effect::Stage { .. } => pair("Change it", "Keep it"),
        Effect::Outcome { .. } => pair("Take it on", "Don't"),
        Effect::Task { .. }
        | Effect::Ask { .. }
        | Effect::WebOff { .. }
        | Effect::Verdict { .. }
        | Effect::Learned { .. } => Vec::new(),
    }
}

/// What Undo of an applied effect is called; `None` when there is nothing
/// to undo (it changed nothing, or started a run).
fn undo_label(e: &MessageEffect) -> Option<String> {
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
        Effect::Stage { stage, .. } => format!("Undo: {} as before", stage.work()),
        Effect::Learned { watch, .. } => format!("Undo: keep raising {}", source_label(watch)),
        Effect::Focus { .. } => "Undo: forget this aim".to_string(),
        Effect::Promise { .. } => "Undo: forget this promise".to_string(),
        Effect::Support {
            commitment_id,
            subject,
            ..
        } => match supported(commitment_id, subject) {
            Supported::Files => "Undo: forget what you said about where it runs".to_string(),
            _ => format!("Undo: forget what you said about {subject}"),
        },
        Effect::Note { text, .. } => format!("Undo: forget \"{text}\""),
        Effect::Wrong { text, .. } => format!("Undo: bring back \"{text}\""),
        // An outcome is cancelled in its job, never by Undo.
        Effect::Start { .. }
        | Effect::Tasks { .. }
        | Effect::Updates { .. }
        | Effect::Verdict { .. }
        | Effect::Outcome { .. } => return None,
    })
}

/// What an answered question says under it; under a start the developer
/// typed, only that it did not start.
fn outcome(e: &MessageEffect) -> Option<String> {
    let start = matches!(
        e.effect,
        Effect::Start { .. } | Effect::Updates { .. } | Effect::Tasks { mode: Some(_), .. }
    );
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
    let delegated = matches!(e.effect, Effect::Outcome { .. });
    Some(match e.state {
        EffectState::Awaiting => return None,
        EffectState::Undone => "Undone.".to_string(),
        EffectState::Failed if start => match e.note.as_deref() {
            Some(why) => format!("It did not start ({why})."),
            None => "It did not start.".to_string(),
        },
        _ if !e.asked => return None,
        // The receipt code made from the record it accepted.
        EffectState::Applied if delegated => {
            e.note.clone().unwrap_or_else(|| "Taken on.".to_string())
        }
        EffectState::Declined if delegated => "Not taken on.".to_string(),
        EffectState::Applied if start => "Started.".to_string(),
        EffectState::Applied if everywhere => "Saved for all projects.".to_string(),
        EffectState::Applied | EffectState::Recorded => "Saved.".to_string(),
        EffectState::Declined if start => "Not now.".to_string(),
        EffectState::Declined => "Not saved.".to_string(),
        EffectState::Refused => e.note.clone().unwrap_or_else(|| "Not saved.".to_string()),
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
        undo_label: undo_label(e),
        outcome: outcome(e),
    }
}
