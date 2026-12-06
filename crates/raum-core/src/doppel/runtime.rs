//! When doppel was not running. doppel runs inside raum: while raum is
//! closed nothing is watched. raum records when it was last alive and when
//! it quit, and what was cut off; at the next start the span in between is
//! one [`RuntimeGap`], kept in the app-wide `runtime_gaps` table
//! (`store/runtime.rs`) so the briefing can say when raum was closed.
//!
//! Everything here is pure; the clock is passed in.

use serde::{Deserialize, Serialize};

use super::model::DoppelActivity;

/// A stop shorter than this is a restart, not a gap worth telling.
pub const MIN_GAP_MS: u64 = 10 * 60 * 1000;
/// Gaps kept; the oldest go first.
pub const MAX_GAPS: usize = 100;

/// `runtime_state` key: the last heartbeat tick, unix ms.
pub const KEY_ALIVE: &str = "alive_ms";
/// `runtime_state` key: when raum last quit cleanly, unix ms.
pub const KEY_QUIT: &str = "quit_ms";
/// `runtime_state` key: what was running at that quit, JSON
/// `Vec<Interrupted>`.
pub const KEY_INTERRUPTED: &str = "interrupted";

/// Something doppel was doing in a project when raum quit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Interrupted {
    pub project: String,
    #[serde(flatten)]
    pub activity: DoppelActivity,
}

/// What came due while raum was closed, listed when it started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaughtUpKind {
    /// A duty whose date or next try fell into the gap.
    Duty,
    /// A routine whose slot fell into the gap.
    Routine,
    /// A focus that expired in the gap.
    FocusExpired,
    /// An investigation cut off by the quit.
    Research,
    /// A fix whose start was cut off by the quit.
    Fix,
    /// Watches not checked since before the gap (`note`: their names).
    Unwatched,
    /// Anything else that was running (a look, a study, a scout).
    Other,
}

/// One thing caught up on after a gap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaughtUp {
    pub project: String,
    pub what: CaughtUpKind,
    /// When it was due, or when it started for something cut off.
    pub due_ms: u64,
    /// The duty id, the routine's name, the card's title, the watch names.
    pub note: String,
    /// The duty or card it is about, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

/// A span in which doppel did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeGap {
    /// Row id, assigned by the store; 0 before it is written.
    #[serde(default)]
    pub id: i64,
    pub from_ms: u64,
    pub to_ms: u64,
    /// raum quit on its own; `false` when it stopped without quitting (a
    /// crash, a forced quit, the machine going off), so `from_ms` is only
    /// its last sign of life.
    pub clean: bool,
    #[serde(default)]
    pub interrupted: Vec<Interrupted>,
    #[serde(default)]
    pub caught_up: Vec<CaughtUp>,
}

/// The gap since doppel last ran, as `(from, to, clean)`, if it is worth
/// recording. `from` is the later of the last alive mark and the last
/// quit; the stop was clean when the quit came last. `None` when nothing
/// was recorded yet, or the gap is shorter than [`MIN_GAP_MS`].
#[must_use]
pub fn closed_gap(alive_ms: u64, quit_ms: u64, now_ms: u64) -> Option<(u64, u64, bool)> {
    let from = alive_ms.max(quit_ms);
    if from == 0 || now_ms.saturating_sub(from) < MIN_GAP_MS {
        return None;
    }
    Some((from, now_ms, quit_ms >= alive_ms))
}

#[cfg(test)]
mod tests;
