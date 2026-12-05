//! operate: an error a log target the developer allowed keeps showing,
//! counted by code (`doppel::logs`) and closed when the logs stop showing
//! it (plan 60 §3.5). Its subject is `logs:<target>:<signature>` or
//! `logs:<target>:rate`. The sync and the step come with P6.5b; until then
//! the reason the picker gives for its step.

use super::Duty;

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(duty: &Duty) -> (String, String) {
    let title = super::work_title(duty);
    (
        format!("{title} keeps showing in the logs"),
        format!("{title} keeps showing in the logs"),
    )
}
