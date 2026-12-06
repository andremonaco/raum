//! evolve: exploring toward the project's focus within the budget, switched
//! on and off only by what the developer writes in the chat (plan 60
//! §3.4). Its subject is `explore:<focus digest>:<date>`. The plan and the
//! exploration come with P6.6; until then the reason the picker gives for
//! its step.

use super::Duty;

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(duty: &Duty) -> (String, String) {
    let title = super::work_title(duty);
    (
        format!("exploring toward your focus: {title}"),
        format!("exploring toward the developer's focus: {title}"),
    )
}
