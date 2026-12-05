//! evolve's sync (plan 60 §3.4): an exploration toward the project's focus
//! is opened when its cadence says so. Comes with P6.6; until then it opens
//! nothing.

use raum_core::doppel::duty::Tell;

use super::super::watch::WatchReport;

/// Bring the kind's duties in `slug` up to this beat. Code only, at any
/// pace; returns what the developer must be told.
pub(super) fn sync(_slug: &str, _report: &WatchReport, _now: u64) -> Vec<Tell> {
    Vec::new()
}
