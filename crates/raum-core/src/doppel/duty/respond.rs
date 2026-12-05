//! respond: one duty per GitHub issue that waits for an answer from the
//! developer, followed until it is answered, fixed, scheduled or declined
//! (plan 60 §3.1). Its subject is `issue:<number>`. The sync and the step
//! come with P6.1; until then the reason the picker gives for its step.

use super::{Duty, age};

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
/// The wait counts from when the duty says the person began waiting (its
/// `created_at_ms`, which the sync sets), not from when doppel noticed.
pub(super) fn reason(duty: &Duty, now_ms: u64) -> (String, String) {
    let waited = age(now_ms.saturating_sub(duty.created_at_ms));
    let title = super::work_title(duty);
    (
        format!("{title} has waited {waited} for an answer from you"),
        format!("{title} has waited {waited} for an answer from the developer"),
    )
}
