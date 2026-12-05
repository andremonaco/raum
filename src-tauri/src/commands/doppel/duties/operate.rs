//! operate's sync (plan 60 §3.5): error counts from the log targets the
//! developer allowed, against their baseline; a new error opens a duty and
//! three quiet hours with traffic close it. Comes with P6.5b; until then it
//! opens nothing.

use raum_core::doppel::duty::Tell;

use super::super::watch::WatchReport;

/// Bring the kind's duties in `slug` up to this beat. Code only, at any
/// pace; returns what the developer must be told.
pub(super) fn sync(_slug: &str, _report: &WatchReport, _now: u64) -> Vec<Tell> {
    Vec::new()
}
