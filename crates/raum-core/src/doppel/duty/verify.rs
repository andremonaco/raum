//! A check a session left open, followed per check, worktree and revision
//! to its own receipt or a CI workflow known to run it. The step is built
//! in P4.3; until then a verify duty waits.

use std::collections::BTreeMap;

use super::engine::{CiRun, Look, Reads, Seen};
use super::{Duty, Step};
use crate::doppel::model::Ledger;

/// One verify duty's step.
#[must_use]
pub fn step(_duty: &Duty, _ledger: &Ledger, _seen: &Seen) -> Step {
    Step::Stay
}

/// What a verify duty needs read this beat.
pub fn reads(_duty: &Duty, _reads: &mut Reads) {}

/// The `(base, head)` pairs whose ancestry a verify duty needs.
#[must_use]
pub fn pairs(_duty: &Duty, _ci: &BTreeMap<String, Look<Vec<CiRun>>>) -> Vec<(String, String)> {
    Vec::new()
}
