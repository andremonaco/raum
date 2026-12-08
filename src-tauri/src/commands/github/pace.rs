//! Pacing shared by the GitHub pollers: why a poller woke, whether a wake is
//! worth a read, and how long to wait before the next one.
//!
//! Everything here is a pure decision so it can be tested without a clock or
//! a `gh` binary. The global rate-limit pause lives in [`super::gh`], next to
//! the call that detects it.

use std::hash::{BuildHasher, Hasher};
use std::time::Duration;

/// A focus-triggered re-read is skipped when the stream's last successful read
/// is younger than this. Switching windows back and forth must not re-read
/// GitHub every time; explicit triggers (a push, a merge, a branch switch, the
/// gate) are never skipped.
pub(super) const FOCUS_FRESHNESS: Duration = Duration::from_secs(15);

/// First retry after a failed read. Doubles per consecutive failure.
pub(super) const BACKOFF_BASE: Duration = Duration::from_secs(30);

/// Ceiling for the error backoff. A persistent failure (a token without the
/// deployments scope, a repo gone private) settles here instead of retrying
/// every half minute forever.
pub(super) const BACKOFF_MAX: Duration = Duration::from_secs(600);

/// Relative spread applied to every scheduled tick, so streams that started
/// together do not keep firing together.
const JITTER: f64 = 0.1;

/// Why a poller was woken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trigger {
    /// The window regained focus. Skipped while the last read is fresh.
    Focus,
    /// Re-read once: a manual refresh, a merge, a branch switch, the gate.
    Nudge,
    /// The remote ref moved. Re-read, then keep following for a while.
    Push,
}

/// True when a focus wake should not read: the last successful read is
/// younger than [`FOCUS_FRESHNESS`]. `None` (never read) always reads.
pub(super) fn focus_is_fresh(last_ok_age: Option<Duration>) -> bool {
    last_ok_age.is_some_and(|age| age < FOCUS_FRESHNESS)
}

/// Wait after `failures` consecutive failed reads: [`BACKOFF_BASE`], doubling,
/// capped at [`BACKOFF_MAX`]. Zero failures is not a failure and gets the base.
pub(super) fn error_backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    BACKOFF_BASE
        .saturating_mul(1u32 << doublings)
        .min(BACKOFF_MAX)
}

/// `d` scaled by `1 + JITTER * unit`, where `unit` is in `[-1, 1]` (clamped).
pub(super) fn jittered(d: Duration, unit: f64) -> Duration {
    d.mul_f64(1.0 + JITTER * unit.clamp(-1.0, 1.0))
}

/// `d` with a random ±10 % spread.
pub(super) fn jitter(d: Duration) -> Duration {
    jittered(d, random_unit())
}

/// A random number in `[-1, 1]`. `RandomState` is seeded per instance, which
/// is plenty for spreading ticks and needs no extra crate.
fn random_unit() -> f64 {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u8(0);
    // The top 53 bits fit an f64 mantissa exactly.
    #[allow(clippy::cast_precision_loss)]
    let fraction = (hasher.finish() >> 11) as f64 / (1u64 << 53) as f64;
    fraction * 2.0 - 1.0
}
