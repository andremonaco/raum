//! tidy: a recurring pass over what has piled up. Code finds first (git,
//! and the dead-code tools the project already has); the model only judges
//! those findings (plan 60 §3.3). Its subject is `tidy:<due date>`, its
//! rung upkeep. The finders and the judge come with P6.4; until then the
//! reason the picker gives for its step.

use super::Duty;

/// Why its step is worth a run: `(the developer's voice, the prompt's)`.
pub(super) fn reason(_duty: &Duty) -> (String, String) {
    (
        "a tidy pass of this project is due".to_string(),
        "a tidy pass of this project is due".to_string(),
    )
}
