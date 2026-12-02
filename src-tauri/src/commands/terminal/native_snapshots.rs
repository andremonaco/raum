//! Reboot snapshots, taken by the backend from tmux (`native/PLAN.md`, wave
//! 5, assignment K; contract 9).
//!
//! Every session with a live bridge is snapshotted: debounced on its output
//! activity (the stamps the bridge keeps in
//! `AppHandleState::session_activity`), captured from tmux on the blocking
//! pool, written through `raum_core::snapshot_store` (a replayable VT
//! stream, size-capped), so loading and the boot GC keep-set need nothing of
//! their own. Whether the grid draws the session does not matter: tmux has
//! its text either way.
//!
//! The scheduler, the quit flush and a continuation
//! (`native_grid_replay_snapshot`) all write through the session's
//! [`owner_lock`], and a capture checks *inside* it that the session is
//! still live, so writes are serialized and a session that has just died
//! (its stored snapshot is what Recover falls back to) is never captured
//! over.
//!
//! Compiled as a child of `native_term` (`#[path]`).

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use raum_core::snapshot_store;
use raum_tmux::TmuxManager;

/// History lines a snapshot starts with: the newest 10 000 rows, the depth
/// a terminal is first seeded with.
///
/// Fixed, whatever depth history on demand (contract 8) has taken the
/// session's terminal to: a snapshot is re-captured and rewritten every 2 to
/// 10 s while output flows, and a 100 000-row one would be ten times the
/// capture and the disk write each time, for history that only a reboot
/// (which loses tmux) ever needs. So a deepened session's reboot snapshot is
/// the newest 10 000 rows plus the screen — plus a continued session's
/// history above them, as before — and stays under the store's 16 MiB cap.
pub(super) const SNAPSHOT_HISTORY_LINES: u32 = 10_000;
/// Floor of the overflow ladder: halving stops here.
const SNAPSHOT_MIN_LINES: u32 = 200;

/// Quiet time after the last output before a snapshot is taken.
pub(super) const SNAPSHOT_DEBOUNCE: Duration = Duration::from_secs(2);
/// Longest a session that never goes quiet waits for its snapshot: a crash
/// loses at most this much tail.
pub(super) const SNAPSHOT_MAX_STALENESS: Duration = Duration::from_secs(10);
/// How often the scheduler looks at activity.
pub(super) const SNAPSHOT_TICK: Duration = Duration::from_secs(1);

/// What the scheduler knows about one live session.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Track {
    /// Newest output instant a written (or deliberately skipped) snapshot
    /// covers. Output after it makes the session dirty.
    pub(super) covered: Option<Instant>,
    /// When the scheduler first saw output the last snapshot does not cover.
    pub(super) dirty_since: Option<Instant>,
    /// A capture/write is running; the session is not scheduled again until
    /// it finishes.
    pub(super) in_flight: bool,
}

impl Track {
    /// Output newer than the last snapshot exists.
    pub(super) fn is_dirty(&self, last_output: Option<Instant>) -> bool {
        last_output.is_some_and(|last| self.covered.is_none_or(|covered| last > covered))
    }

    /// The scheduler's decision for one tick: whether to snapshot now.
    /// Updates `dirty_since`. Due once output has been quiet for
    /// [`SNAPSHOT_DEBOUNCE`], or has kept coming for [`SNAPSHOT_MAX_STALENESS`]
    /// since the last snapshot was overtaken.
    pub(super) fn due(&mut self, now: Instant, last_output: Option<Instant>) -> bool {
        if self.in_flight {
            return false;
        }
        let Some(last) = last_output.filter(|_| self.is_dirty(last_output)) else {
            self.dirty_since = None;
            return false;
        };
        let since = *self.dirty_since.get_or_insert(now);
        now.saturating_duration_since(last) >= SNAPSHOT_DEBOUNCE
            || now.saturating_duration_since(since) >= SNAPSHOT_MAX_STALENESS
    }

    /// A snapshot that started after `observed` was the last output instant
    /// has finished (written, refused, or failed — either way it is not
    /// retried until there is newer output).
    pub(super) fn finished(&mut self, observed: Option<Instant>) {
        self.in_flight = false;
        self.covered = self.covered.max(observed);
        self.dirty_since = None;
    }
}

/// Per-session lock every snapshot write takes, see the module docs.
fn owner_lock(session_id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    // Drop locks nobody holds or waits on, so the map tracks live sessions
    // rather than every session ever snapshotted.
    if locks.len() > 64 {
        locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    locks.entry(session_id.to_string()).or_default().clone()
}

/// A digest of the bytes last persisted per session, so a capture that has
/// not changed is not written again. A full-screen program's session keeps
/// printing while the normal buffer under it — what the snapshot holds —
/// stays the same, so it would otherwise be rewritten (megabytes, atomic
/// swap) every [`SNAPSHOT_MAX_STALENESS`]. Read and written under the
/// session's owner lock; forgotten with the session and on every delete.
fn written() -> &'static Mutex<HashMap<String, u64>> {
    static WRITTEN: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    WRITTEN.get_or_init(Mutex::default)
}

fn digest(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn remember_written(session_id: &str, digest: Option<u64>) {
    let mut written = written().lock().unwrap_or_else(PoisonError::into_inner);
    match digest {
        Some(digest) => {
            written.insert(session_id.to_string(), digest);
        }
        None => {
            written.remove(session_id);
        }
    }
}

fn last_written(session_id: &str) -> Option<u64> {
    written()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session_id)
        .copied()
}

/// Forget what was last written for a session that has ended.
pub(super) fn forget(session_id: &str) {
    remember_written(session_id, None);
}

/// Delete `session_id`'s snapshot under its owner lock: a write already in
/// flight (it found the session live, then started capturing) lands first
/// and is deleted with it, instead of landing after the delete and leaving
/// a closed session's snapshot on disk. The caller has already detached the
/// session, so no later write starts. Blocking: it waits for that write.
pub(super) fn delete(session_id: &str) -> io::Result<()> {
    let lock = owner_lock(session_id);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    remember_written(session_id, None);
    snapshot_store::delete_for_session(session_id)
}

/// Where snapshots are kept: [`Disk`] (the snapshot store) in the app; a
/// map in tests, which must never touch the user's snapshot directory.
pub(super) trait Store {
    fn load(&self, session_id: &str) -> io::Result<Option<Vec<u8>>>;
    /// `Ok(false)`: over the size cap, nothing written.
    fn persist(&self, session_id: &str, bytes: &[u8]) -> io::Result<bool>;
}

/// `raum_core::snapshot_store`.
pub(super) struct Disk;

impl Store for Disk {
    fn load(&self, session_id: &str) -> io::Result<Option<Vec<u8>>> {
        snapshot_store::load(session_id)
    }

    fn persist(&self, session_id: &str, bytes: &[u8]) -> io::Result<bool> {
        snapshot_store::persist(session_id, bytes)
    }
}

/// Ends a continued session's history inside the snapshot of the session
/// that continues it (`native_grid_replay_snapshot`): an OSC no terminal
/// knows, so replaying the snapshot shows nothing of it (Ghostty and tmux
/// ignore unknown OSCs, and a continuation strips it with every other OSC).
/// It is how the link survives an app restart while tmux lives: the
/// continued rows are the bytes before it ([`continued_part`]). Kept in the
/// session's own snapshot file, it goes when that file goes (a kill, the
/// boot GC of a session that no longer exists) and stays while it stays.
pub(super) const CONTINUED_MARK: &[u8] = b"\x1b]7700;raum-continued-above\x1b\\";

/// The continued history at the start of a snapshot, if it has one.
pub(super) fn continued_part(snapshot: &[u8]) -> Option<&[u8]> {
    let at = snapshot
        .windows(CONTINUED_MARK.len())
        .position(|w| w == CONTINUED_MARK)?;
    Some(&snapshot[..at]).filter(|part| !part.is_empty())
}

/// Outcome of [`write_native`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Written {
    /// The snapshot on disk is now this capture.
    Yes,
    /// Not written: the capture is the bytes last written.
    Unchanged,
    /// Not written: the session has no live bridge (any more).
    NotLive,
    /// Not written: even the smallest capture is over the store's cap.
    TooLarge,
}

/// Capture `session_id`'s normal buffer from tmux and persist it, if the
/// session is still `live` once the owner lock is held. Starts at
/// [`SNAPSHOT_HISTORY_LINES`] and halves on the store's size cap.
/// `earlier`: the history of a session this one continues
/// (`native_grid_replay_snapshot`), written above the capture; dropped if
/// even the smallest capture does not fit beside it. Blocking: run on the
/// blocking pool. The continued history ends with [`CONTINUED_MARK`].
pub(super) fn write_native(
    tmux: &TmuxManager,
    session_id: &str,
    earlier: Option<&[u8]>,
    live: impl Fn(&str) -> bool,
) -> Result<Written, String> {
    write_native_to(&Disk, tmux, session_id, earlier, live)
}

/// [`write_native`] into `store`.
pub(super) fn write_native_to(
    store: &impl Store,
    tmux: &TmuxManager,
    session_id: &str,
    earlier: Option<&[u8]>,
    live: impl Fn(&str) -> bool,
) -> Result<Written, String> {
    let lock = owner_lock(session_id);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if !live(session_id) {
        return Ok(Written::NotLive);
    }
    let mut earlier = earlier;
    let mut lines = SNAPSHOT_HISTORY_LINES;
    loop {
        let capture = tmux
            .capture_normal_buffer(session_id, lines)
            .map_err(|e| format!("capture: {e}"))?;
        if capture.is_empty() {
            // Nothing to keep; leave whatever is on disk alone.
            return Ok(Written::Yes);
        }
        let bytes = match earlier {
            Some(earlier) => [earlier, CONTINUED_MARK, b"\r\n", &capture].concat(),
            None => capture,
        };
        let digest = digest(&bytes);
        if last_written(session_id) == Some(digest) {
            return Ok(Written::Unchanged);
        }
        match store.persist(session_id, &bytes) {
            Ok(true) => {
                remember_written(session_id, Some(digest));
                return Ok(Written::Yes);
            }
            Ok(false) if lines > SNAPSHOT_MIN_LINES => {
                lines = (lines / 2).max(SNAPSHOT_MIN_LINES);
            }
            Ok(false) if earlier.is_some() => {
                earlier = None;
                lines = SNAPSHOT_HISTORY_LINES;
            }
            Ok(false) => return Ok(Written::TooLarge),
            Err(e) => return Err(format!("persist: {e}")),
        }
    }
}

/// Store `earlier` (a continued session's history) as `session_id`'s
/// snapshot unless it already has one, under the owner lock. From here on
/// the history no longer depends on the old session's file, which its own
/// lifecycle (a kill, the boot GC) may delete; the session's own snapshots
/// carry it on ([`write_native`]). True when it was written.
pub(super) fn persist_continuation(
    store: &impl Store,
    session_id: &str,
    earlier: &[u8],
) -> io::Result<bool> {
    let lock = owner_lock(session_id);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    if store
        .load(session_id)?
        .is_some_and(|bytes| !bytes.is_empty())
    {
        return Ok(false);
    }
    remember_written(session_id, None);
    store.persist(session_id, &[earlier, CONTINUED_MARK].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn no_output_or_covered_output_is_never_due() {
        let t0 = Instant::now();
        let mut track = Track::default();
        assert!(!track.due(at(t0, 60_000), None));
        track.covered = Some(at(t0, 500));
        assert!(!track.due(at(t0, 60_000), Some(at(t0, 500))));
        assert!(!track.due(at(t0, 60_000), Some(at(t0, 100))));
        assert_eq!(track.dirty_since, None);
    }

    #[test]
    fn output_is_snapshotted_once_it_has_been_quiet_for_the_debounce() {
        let t0 = Instant::now();
        let mut track = Track::default();
        let last = Some(at(t0, 0));
        assert!(!track.due(at(t0, 1_000), last));
        assert!(!track.due(at(t0, 1_999), last));
        assert!(track.due(at(t0, 2_000), last));
    }

    #[test]
    fn output_that_never_goes_quiet_is_snapshotted_at_the_staleness_cap() {
        let t0 = Instant::now();
        let mut track = Track::default();
        // A stamp every tick, always fresh: never quiet.
        for tick in 0..10 {
            let now = at(t0, tick * 1_000);
            assert!(!track.due(now, Some(now)), "tick {tick}");
        }
        let now = at(t0, 10_000);
        assert!(track.due(now, Some(now)));
    }

    #[test]
    fn a_finished_snapshot_covers_what_it_saw_and_newer_output_is_dirty_again() {
        let t0 = Instant::now();
        let mut track = Track::default();
        assert!(track.due(at(t0, 3_000), Some(at(t0, 0))));
        track.in_flight = true;
        // In flight: never scheduled twice.
        assert!(!track.due(at(t0, 9_000), Some(at(t0, 0))));
        track.finished(Some(at(t0, 0)));
        assert!(!track.in_flight);
        assert!(!track.is_dirty(Some(at(t0, 0))));
        assert!(!track.due(at(t0, 9_000), Some(at(t0, 0))));
        // Output during the capture is not covered by it.
        assert!(track.is_dirty(Some(at(t0, 1))));
        assert!(!track.due(at(t0, 2_000), Some(at(t0, 1_000))));
        assert!(track.due(at(t0, 3_000), Some(at(t0, 1_000))));
        // A late finish never moves coverage backwards.
        track.finished(Some(at(t0, 1_000)));
        track.finished(Some(at(t0, 10)));
        assert_eq!(track.covered, Some(at(t0, 1_000)));
    }
}
