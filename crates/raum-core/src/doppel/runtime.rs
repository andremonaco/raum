//! When doppel was not running. doppel runs inside raum: while raum is
//! closed nothing is watched. raum keeps one mark of when doppel was last
//! alive (every heartbeat tick, and the quit); at the next start the span
//! since then is one [`RuntimeGap`], kept in the app-wide `runtime_gaps`
//! table (`store/runtime.rs`) so the briefing can say when raum was closed.
//!
//! Everything here is pure; the clock is passed in.

use serde::{Deserialize, Serialize};

/// A stop shorter than this is a restart, not a gap worth telling.
pub const MIN_GAP_MS: u64 = 10 * 60 * 1000;
/// Gaps kept; the oldest go first.
pub const MAX_GAPS: usize = 100;

/// `runtime_state` key: when doppel was last alive (a heartbeat tick or
/// the quit), unix ms.
pub const KEY_ALIVE: &str = "alive_ms";

/// A span in which doppel did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeGap {
    /// Row id, assigned by the store; 0 before it is written.
    #[serde(default)]
    pub id: i64,
    pub from_ms: u64,
    pub to_ms: u64,
}

/// The gap since doppel was last alive, as `(from, to)`, if it is worth
/// recording. `None` when nothing was recorded yet, or the gap is shorter
/// than [`MIN_GAP_MS`].
#[must_use]
pub fn closed_gap(alive_ms: u64, now_ms: u64) -> Option<(u64, u64)> {
    if alive_ms == 0 || now_ms.saturating_sub(alive_ms) < MIN_GAP_MS {
        return None;
    }
    Some((alive_ms, now_ms))
}

#[cfg(test)]
mod tests;
