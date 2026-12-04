//! What an investigation decided, and who acts on it next. The step is
//! built in P4.5; until then a decision duty waits.

use super::engine::Seen;
use super::{Duty, Step};
use crate::doppel::model::Ledger;

/// One decision duty's step.
#[must_use]
pub fn step(_duty: &Duty, _ledger: &Ledger, _seen: &Seen) -> Step {
    Step::Stay
}
