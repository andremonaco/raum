//! A fix doppel started, followed past its merge: the default branch's
//! workflows at the merge commit, a deployment of it to each environment it
//! is owed to, then a fresh check that the report is gone. The step is
//! built in P4.4; until then a fix duty waits.

use super::engine::{Reads, Seen};
use super::{Duty, Step};
use crate::doppel::model::Ledger;

/// One fix duty's step.
#[must_use]
pub fn step(_duty: &Duty, _ledger: &Ledger, _seen: &Seen) -> Step {
    Step::Stay
}

/// What a fix duty needs read this beat.
pub fn reads(_duty: &Duty, _ledger: &Ledger, _reads: &mut Reads) {}
