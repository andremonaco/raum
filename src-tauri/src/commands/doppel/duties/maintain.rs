//! maintain's sync (plan 60 §3.2): one duty per dependency update that is not
//! a plain merge, opened, moved and closed from the Dependabot pull requests
//! and the security alerts. Comes with P6.3; until then it opens nothing.

use raum_core::doppel::duty::Tell;

use super::super::watch::WatchReport;

/// Bring the kind's duties in `slug` up to this beat. Code only, at any
/// pace; returns what the developer must be told.
pub(super) fn sync(_slug: &str, _report: &WatchReport, _now: u64) -> Vec<Tell> {
    Vec::new()
}
