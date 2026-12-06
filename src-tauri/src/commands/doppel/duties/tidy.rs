//! tidy's sync (plan 60 §3.3): when a tidy pass is due, the project's own
//! tools and git collect the findings, and a pass duty waits for the judge.
//! Comes with P6.4; until then it opens nothing.

use raum_core::doppel::duty::Tell;

use super::super::watch::WatchReport;

/// Bring the kind's duties in `slug` up to this beat. Code only, at any
/// pace; returns what the developer must be told.
pub(super) fn sync(_slug: &str, _report: &WatchReport, _now: u64) -> Vec<Tell> {
    Vec::new()
}
