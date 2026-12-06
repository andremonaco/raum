//! Shadow credit for lessons (plan 70 §3.1 "Credit", package L8, D4).
//!
//! Whether a lesson changes what doppel decides is measured, not asked: at
//! most once a week per project, and only while more than half of the
//! budget is left, a finished look that showed lessons is run again with
//! the same model and the same prompt, except that the lessons section
//! says it has learned nothing yet. Code compares the two answers' cards,
//! resolves and escalations. Every lesson that look showed is counted as
//! checked; when the answers differ, as having changed the decision too.
//! The shadow's answer is never applied.

use std::collections::BTreeSet;

use super::super::ledger::title_key;
use super::super::model::{DoppelOps, Ledger};
use super::super::prompt::{NO_LESSONS_SECTION, lessons_section, shown_lessons};
use super::super::tempo::Pace;
use super::DAY_MS;

/// At most one shadow run a week per project.
pub const SHADOW_GAP_MS: u64 = 7 * DAY_MS;

/// A look to run again without its lessons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    /// The look's prompt with only the lessons section replaced.
    pub prompt: String,
    /// The lessons the look showed, credited by the comparison.
    pub lessons: Vec<String>,
}

/// Whether a shadow run may start now: the budget leaves full pace, none
/// started in the last week.
#[must_use]
pub fn shadow_due(ledger: &Ledger, pace: Pace, now_ms: u64) -> bool {
    pace == Pace::Full && now_ms.saturating_sub(ledger.last_shadow_ms) >= SHADOW_GAP_MS
}

/// Take the week's shadow run: stamps it when [`shadow_due`], so a second
/// call the same week gets `false`. Stamped before the run, so a run that
/// fails still counts.
pub fn begin_shadow(ledger: &mut Ledger, pace: Pace, now_ms: u64) -> bool {
    if !shadow_due(ledger, pace, now_ms) {
        return false;
    }
    ledger.last_shadow_ms = now_ms;
    true
}

/// The shadow of a look rendered from `ledger` as `prompt`: the same text
/// byte for byte, with only [`lessons_section`] replaced by what a look
/// that learned nothing is shown. `None` when the look showed no lesson,
/// or the section is not in the prompt exactly once.
#[must_use]
pub fn shadow_of(prompt: &str, ledger: &Ledger) -> Option<Shadow> {
    let lessons: Vec<String> = shown_lessons(ledger)
        .into_iter()
        .map(|l| l.id.clone())
        .collect();
    if lessons.is_empty() {
        return None;
    }
    let section = lessons_section(ledger);
    if prompt.matches(section.as_str()).count() != 1 {
        return None;
    }
    Some(Shadow {
        prompt: prompt.replacen(section.as_str(), NO_LESSONS_SECTION, 1),
        lessons,
    })
}

/// What a look decided, as code compares it: each card it adds (by the ids
/// it decides, else its sources, else its title, with the stronger agent it
/// asks for), each card it resolves, each escalation. Everything else
/// (wording, notes, knowledge) does not count.
#[must_use]
pub fn decisions(ops: &DoppelOps) -> BTreeSet<String> {
    let sorted = |v: &Option<Vec<String>>| {
        let mut v: Vec<String> = v
            .iter()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        v.sort();
        v.dedup();
        v.join(",")
    };
    let mode = |m: &Option<String>| {
        m.as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(|m| format!(" -> {m}"))
            .unwrap_or_default()
    };
    let mut out = BTreeSet::new();
    for op in &ops.ops {
        let id = op.id.as_deref().unwrap_or("").trim();
        match op.op.as_str() {
            "add" => {
                let key = [sorted(&op.inputs), sorted(&op.sources)]
                    .into_iter()
                    .find(|k| !k.is_empty())
                    .unwrap_or_else(|| title_key(op.title.as_deref().unwrap_or("")));
                out.insert(format!("add {key}{}", mode(&op.mode)));
            }
            "resolve" => {
                out.insert(format!("resolve {id}"));
            }
            "escalate" => {
                out.insert(format!("escalate {id}{}", mode(&op.mode)));
            }
            _ => {}
        }
    }
    out
}

/// Count one comparison at `now_ms`: every lesson in `lessons` still held
/// was checked, and changed the decision when `differed`. How many were
/// counted.
pub fn credit(ledger: &mut Ledger, lessons: &[String], differed: bool, now_ms: u64) -> usize {
    let mut counted = 0;
    for lesson in ledger
        .lessons
        .iter_mut()
        .filter(|l| lessons.contains(&l.id))
    {
        lesson.credit.checked = lesson.credit.checked.saturating_add(1);
        if differed {
            lesson.credit.differed = lesson.credit.differed.saturating_add(1);
        }
        lesson.credit.last_ms = now_ms;
        counted += 1;
    }
    counted
}

/// Compare the look's answer with its shadow's and credit the lessons.
pub fn settle(
    ledger: &mut Ledger,
    lessons: &[String],
    look: &DoppelOps,
    shadow: &DoppelOps,
    now_ms: u64,
) -> usize {
    credit(
        ledger,
        lessons,
        decisions(look) != decisions(shadow),
        now_ms,
    )
}

#[cfg(test)]
mod tests;
