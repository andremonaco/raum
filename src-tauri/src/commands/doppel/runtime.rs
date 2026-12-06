//! When doppel ran and when it did not (`raum_core::doppel::runtime`). The
//! heartbeat marks doppel alive every tick; quitting raum records the quit
//! and what it cut off, and stops every process doppel started
//! ([`super::process::kill_all_groups`]); the next start turns the span in
//! between into one stored gap.

use raum_core::doppel::DoppelStore;
use raum_core::doppel::runtime::{
    Interrupted, KEY_ALIVE, KEY_INTERRUPTED, KEY_QUIT, RuntimeGap, closed_gap,
};
use tracing::{info, warn};

/// What the start found of the last run.
#[derive(Debug, Default)]
pub(super) struct Started {
    /// The span doppel did not run, stored; `None` for a first start or a
    /// short restart.
    pub(super) gap: Option<RuntimeGap>,
    /// What the last quit cut off, whatever the length of the gap.
    pub(super) interrupted: Vec<Interrupted>,
}

/// doppel starts: store the gap since it last ran, if there is one worth
/// telling, and take what the last quit cut off. From here on doppel is
/// alive.
pub(super) fn begin(store: &DoppelStore, now: u64) -> Started {
    let interrupted: Vec<Interrupted> = store
        .runtime_get(KEY_INTERRUPTED)
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    let alive = store.runtime_ms(KEY_ALIVE);
    let quit = store.runtime_ms(KEY_QUIT);
    let gap = closed_gap(alive, quit, now).and_then(|(from_ms, to_ms, clean)| {
        let mut gap = RuntimeGap {
            id: 0,
            from_ms,
            to_ms,
            clean,
            interrupted: interrupted.clone(),
            caught_up: Vec::new(),
        };
        match store.record_gap(&gap) {
            Ok(id) => {
                gap.id = id;
                info!(from_ms, to_ms, clean, "doppel: was not running");
                Some(gap)
            }
            Err(e) => {
                warn!(error = %e, "doppel: recording when it was not running failed");
                None
            }
        }
    });
    let now = now.to_string();
    if let Err(e) = store.runtime_set(&[(KEY_ALIVE, Some(&now)), (KEY_INTERRUPTED, None)]) {
        warn!(error = %e, "doppel: marking the start failed");
    }
    Started { gap, interrupted }
}

/// The heartbeat ticked: doppel is running.
pub(super) fn mark_alive(store: &DoppelStore, now: u64) {
    if let Err(e) = store.runtime_set(&[(KEY_ALIVE, Some(&now.to_string()))]) {
        warn!(error = %e, "doppel: marking it alive failed");
    }
}

/// raum quits: record when, and what doppel was doing then.
pub(super) fn record_stop(store: &DoppelStore, running: Vec<Interrupted>, now: u64) {
    let running = serde_json::to_string(&running).unwrap_or_else(|_| "[]".into());
    let now = now.to_string();
    if let Err(e) = store.runtime_set(&[(KEY_QUIT, Some(&now)), (KEY_INTERRUPTED, Some(&running))])
    {
        warn!(error = %e, "doppel: recording the quit failed");
    }
}

#[cfg(test)]
mod tests;
