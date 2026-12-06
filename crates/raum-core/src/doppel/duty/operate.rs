//! operate: an error a log target the developer allowed keeps showing,
//! counted by code (`doppel::logs`) and closed when the logs stop showing
//! it (plan 60 §3.5). Its subject is `logs:<target>:<signature>` or
//! `logs:<target>:rate`. The sync and the step come with P6.5b; until then
//! the reason the picker gives for its step.

use super::Duty;
use crate::doppel::knowledge::{LogTarget, Probe};

/// What leaves the computer when doppel counts a target's errors.
const TARGET_NOTE: &str = "I only count and group them. Up to three cleaned-up examples of a \
                           new error leave this computer so the model can describe it.";

/// One item of the check question for target `t` (plan 60 §3.9): its
/// label and its note. A target converted from a paused probe says what it
/// replaces.
#[must_use]
pub fn target_item(t: &LogTarget) -> (String, String) {
    let label = format!("count errors in {} every 15 minutes", t.label);
    let note = match &t.was {
        Some(command) => format!(
            "I used to read `{command}` every heartbeat. I now count errors instead of reading \
             lines. {TARGET_NOTE}"
        ),
        None => TARGET_NOTE.to_string(),
    };
    (label, note)
}

/// The item for a paused probe no target can be built from: it stays off
/// whatever the answer.
#[must_use]
pub fn unconvertible_item(p: &Probe) -> (String, String) {
    (
        format!(
            "stop `{}` for good: I cannot count errors from it",
            p.command
        ),
        format!(
            "I used to read `{}` every heartbeat. I cannot turn it into error counts, so I \
             will not run it again.",
            p.command
        ),
    )
}

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(duty: &Duty) -> (String, String) {
    let title = super::work_title(duty);
    (
        format!("{title} keeps showing in the logs"),
        format!("{title} keeps showing in the logs"),
    )
}
