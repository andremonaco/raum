//! respond's sync (plan 60 §3.1): one duty per issue waiting for an answer
//! from the developer, opened, moved and closed from what `gh` shows.
//! Comes with P6.1; until then it opens nothing.

use raum_core::doppel::duty::Tell;

use super::super::watch::WatchReport;

/// Bring the kind's duties in `slug` up to this beat. Code only, at any
/// pace; returns what the developer must be told.
pub(super) fn sync(_slug: &str, _report: &WatchReport, _now: u64) -> Vec<Tell> {
    Vec::new()
}
