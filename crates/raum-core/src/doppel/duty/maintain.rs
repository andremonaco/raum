//! maintain: one duty per dependency update that is not a plain merge (a
//! red, major, unclassified or long-conflicting Dependabot pull request, or
//! a critical or high security alert), followed until it is merged, fixed,
//! held or declined (plan 60 §3.2). Its subject is `update:<package>` or
//! `update:pr-<number>`. The sync and the step come with P6.3; until then
//! the reason the picker gives for its step.

use super::Duty;

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(duty: &Duty) -> (String, String) {
    let title = super::work_title(duty);
    (
        format!("{title} needs a decision from you"),
        format!("{title} needs a decision from the developer"),
    )
}
