//! When doppel was not running. doppel runs inside raum: while raum is
//! closed nothing is watched. raum records when it was last alive and when
//! it quit, and what was cut off; at the next start the span in between is
//! one [`RuntimeGap`], kept in the app-wide `runtime_gaps` table
//! (`store/runtime.rs`) so the briefing can say when raum was closed.
//!
//! Everything here is pure; the clock is passed in.

use serde::{Deserialize, Serialize};

use super::duty::{Duty, due_between};
use super::model::{DoppelActivity, Ledger};
use super::routines::Schedule;
use super::situation::Focus;

/// A stop shorter than this is a restart, not a gap worth telling.
pub const MIN_GAP_MS: u64 = 10 * 60 * 1000;
/// A watch counts as one doppel was keeping when it answered within this
/// long before the gap; older ones were switched off or removed.
pub const WATCHED_BEFORE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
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
    /// Watches not checked since before the gap (`note`: their names,
    /// comma-separated).
    Unwatched,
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

/// The slot of a routine next due after `last_ms`, when it fell into
/// `[from_ms, to_ms]`: it came due while raum was closed. A routine fires
/// at most once per due time, so one slot is reported however many were
/// missed.
#[must_use]
pub fn missed_slot(
    schedule: Schedule,
    last_ms: u64,
    from_ms: u64,
    to_ms: u64,
    offset_secs: i32,
) -> Option<u64> {
    let slot = schedule.next_after(last_ms, offset_secs);
    (from_ms..=to_ms).contains(&slot).then_some(slot)
}

/// The watches of `ledger` that doppel was keeping before the gap (an
/// answer within [`WATCHED_BEFORE_MS`] of it) and that have not answered
/// since it started, by name.
#[must_use]
pub fn unwatched(ledger: &Ledger, from_ms: u64) -> Vec<String> {
    let since = from_ms.saturating_sub(WATCHED_BEFORE_MS);
    ledger
        .checked_at_ms
        .iter()
        .filter(|(_, at)| (since..from_ms).contains(*at))
        .map(|(watch, _)| watch.clone())
        .collect()
}

/// The gap among `gaps` that holds `at_ms`, if any.
#[must_use]
pub fn gap_holding(gaps: &[RuntimeGap], at_ms: u64) -> Option<&RuntimeGap> {
    gaps.iter().find(|g| (g.from_ms..=g.to_ms).contains(&at_ms))
}

/// The line a routine's report gets when its slot fell into one of `gaps`:
/// the look then knows it is late. `offset_secs`: the local offset from UTC.
#[must_use]
pub fn late_routine_line(due_ms: u64, gaps: &[RuntimeGap], offset_secs: i32) -> Option<String> {
    gap_holding(gaps, due_ms).map(|_| {
        format!(
            "(due at {}; raum was closed then)",
            super::prompt::when(due_ms, offset_secs / 60)
        )
    })
}

/// A routine's schedule, and when it last fired or was first seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineSlot {
    pub name: String,
    pub schedule: Schedule,
    pub since_ms: u64,
}

/// What came due in one project during `[from_ms, to_ms]`: live duties
/// whose date or next try fell into it (nothing is written to them:
/// lateness is read from `due_ms` against the gap whenever it is shown),
/// routine slots, a focus that expired, and the watches not checked since
/// before it. Earliest first; the unwatched watches last.
#[must_use]
pub fn caught_up(
    project: &str,
    ledger: &Ledger,
    duties: &[Duty],
    routines: &[RoutineSlot],
    from_ms: u64,
    to_ms: u64,
    offset_secs: i32,
) -> Vec<CaughtUp> {
    let mut found: Vec<CaughtUp> = Vec::new();
    let inside = |t: Option<u64>| t.filter(|t| (from_ms..=to_ms).contains(t));
    for duty in due_between(duties, from_ms, to_ms) {
        let due = [inside(duty.due_ms), inside(duty.retry_at_ms)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(from_ms);
        found.push(CaughtUp {
            project: project.to_string(),
            what: CaughtUpKind::Duty,
            due_ms: due,
            note: duty.title.clone(),
            id: Some(duty.id.clone()),
        });
    }
    for routine in routines {
        if let Some(slot) = missed_slot(
            routine.schedule,
            routine.since_ms,
            from_ms,
            to_ms,
            offset_secs,
        ) {
            found.push(CaughtUp {
                project: project.to_string(),
                what: CaughtUpKind::Routine,
                due_ms: slot,
                note: routine.name.clone(),
                id: None,
            });
        }
    }
    if let Some(Focus {
        id,
        text,
        expires_ms,
        ..
    }) = &ledger.situation.focus
        && (from_ms..=to_ms).contains(expires_ms)
    {
        found.push(CaughtUp {
            project: project.to_string(),
            what: CaughtUpKind::FocusExpired,
            due_ms: *expires_ms,
            note: text.clone(),
            id: Some(id.clone()),
        });
    }
    found.sort_by_key(|c| c.due_ms);
    let watches = unwatched(ledger, from_ms);
    if !watches.is_empty() {
        found.push(CaughtUp {
            project: project.to_string(),
            what: CaughtUpKind::Unwatched,
            due_ms: from_ms,
            note: watches.join(", "),
            id: None,
        });
    }
    found
}

#[cfg(test)]
mod tests;
