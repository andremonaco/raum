//! Tauri-managed shared state. Wave 2 fills in TmuxManager / agent registry / etc.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use raum_core::store::ConfigStore;
use raum_hooks::EventSocketHandle;
use raum_tmux::TmuxManager;

use crate::commands::agent::{AgentEventBus, AgentRegistry, ModelsCache};
use crate::commands::git_watcher::GitHeadWatcher;
use crate::commands::harness_runtime::HarnessRuntimeRegistry;

/// Shared app state. Other Wave-2 agents may add sibling fields here; keep the
/// additions additive so parallel waves don't clobber each other.
pub struct AppHandleState {
    pub config_store: Mutex<ConfigStore>,
    /// Directory passed on the command line at a *cold* launch (`raum <dir>`),
    /// resolved to an absolute path by `cli::parse_open_path` in `run()` before
    /// the window mounts. The frontend drains this once on boot via
    /// `cli_take_pending_open` and opens/focuses the project. `None` for a plain
    /// `raum` launch. The already-running case takes a different path entirely
    /// (the single-instance callback emits `cli-open-project`).
    pub pending_cli_open: Mutex<Option<PathBuf>>,
    /// §3 — owns the `-L raum` tmux socket. Wrapped in `Arc` so we can hand
    /// clones to per-session background tasks without taking the Mutex.
    pub tmux: Arc<TmuxManager>,
    /// §3.4 — registry of live terminal sessions (Channel handles, fifo paths,
    /// coalescer join handles). Protected by a std `Mutex` because all command
    /// entry points are `#[tauri::command]` handlers running on a worker pool.
    pub terminals: Mutex<crate::commands::terminal::TerminalRegistry>,
    /// §7 — agent adapter registry + per-session state machines.
    pub agents: Mutex<AgentRegistry>,
    /// §7.8 — broadcast channel that fan-outs `AgentStateChanged` records from
    /// raum-core to the Tauri event bus. The bridge task is spawned lazily on
    /// first use (see `commands::agent::ensure_bridge_running`).
    pub agent_events: AgentEventBus,
    /// Per-project `.git/HEAD` watchers. Each entry emits
    /// `worktree-branches-changed` when the underlying HEAD changes so the UI
    /// can refresh branch badges without polling.
    pub git_watchers: Mutex<HashMap<String, GitHeadWatcher>>,
    /// Backend-owned worktree status service: per-subscribed-path watch
    /// tasks that recompute git status on triggers (mutations, watcher
    /// pulses, focus, slow fallback) and push `worktree-status-changed`
    /// events. Populated once during Tauri `setup` (needs an `AppHandle`);
    /// `None` when setup failed — status then degrades to the one-shot
    /// `worktree_status` command.
    pub status_service: Mutex<Option<crate::commands::worktree::WorktreeStatusService>>,
    /// Per-worktree GitHub pull-request poll service. Same lifecycle as
    /// [`Self::status_service`]: populated during Tauri `setup`, `None` when
    /// that failed — the PR chip then simply never appears.
    pub github_pr: Mutex<Option<crate::commands::github::GithubPrService>>,
    /// Pull-request review gate: runs the configured reviewers in the
    /// background and decides whether a PR may merge. Fed by
    /// [`Self::github_pr`]; `None` when setup failed — nothing is gated then.
    pub review_gate: Mutex<Option<crate::commands::github::ReviewGateService>>,
    /// Deployments + releases poll service for the active project.
    pub github_repo: Mutex<Option<crate::commands::github::GithubRepoService>>,
    /// §7.6 — hook-event UDS socket handle. Populated once during Tauri
    /// `setup`; `None` when socket bind failed (logged as a warning so we
    /// degrade to the silence heuristic instead of crashing the app).
    ///
    /// The drain task that forwards events into the state-machine bridge
    /// takes ownership of the `rx` receiver; we keep the handle alive here
    /// only to hold the `JoinHandle` + socket path for diagnostics.
    pub event_socket: Mutex<Option<EventSocketHandle>>,
    /// Phase 6: per-session harness-runtime registry holding channels
    /// and repliers for the split trait surface
    /// (`HarnessRuntime` / `NotificationSetup`). Mirrors
    /// [`AgentRegistry`] but operates on the typed adapter structs so
    /// permission replies flow through the right transport (hook
    /// response, HTTP reply, …).
    pub harness_runtimes: HarnessRuntimeRegistry,
    /// Phase 6: `mpsc::Sender` clone used by notification channels to
    /// push events onto the same drain loop the UDS socket uses. Set
    /// once during `bootstrap_event_socket` so per-session channel
    /// tasks can push into it without touching the event socket
    /// handle's `rx` directly.
    pub channel_event_tx: Mutex<Option<tokio::sync::mpsc::Sender<raum_hooks::HookEvent>>>,
    /// Per-session timestamp of the last PTY output chunk, used by the
    /// silence-tick task (`commands::agent::spawn_silence_tick`) to drive
    /// fallback `Working -> Idle` and output-based `* -> Working`
    /// recovery when no explicit hook fires.
    /// Populated inside the PTY bytes callback in
    /// `commands::terminal::open_bridge_and_monitor`; cleared when a
    /// session is killed or reattached away from.
    pub session_activity: Arc<SessionActivity>,
    /// Per-session "the webview is not rendering this pane" flags — see
    /// [`OutputDelivery`].
    pub output_delivery: Arc<OutputDelivery>,
    /// Last working directory each harness session reported through its
    /// hooks. Lets `commands::terminal::relocate` notice a session crossing
    /// into another worktree and move its pane along.
    pub session_cwds: crate::commands::terminal::SessionCwdTracker,
    /// Per-session resize/attach geometry gate. `terminal_resize` and
    /// `terminal_reattach` both mutate the same tmux window + PTY viewport;
    /// serialize those operations per session so a live user drag cannot
    /// interleave with startup/recovery attach geometry.
    pub terminal_resize_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Wall-clock timestamp (epoch seconds) of the most recent hook
    /// event received over the UDS socket or an SSE channel. `None`
    /// means nothing has ever arrived — the typical diagnostic answer
    /// to "why is raum not showing busy state?". Updated by
    /// `commands::agent::drive_event_socket`.
    pub last_hook_at: Arc<Mutex<Option<LastHook>>>,
    /// Cross-harness review feature: maps each reviewer session id to the
    /// session id it is reviewing. Populated by `start_review`, consumed by
    /// the frontend via the `review:linked` / `review:unlinked` Tauri events
    /// (the events carry the relationship; this map is mostly diagnostic
    /// and lets us clean up on session teardown). Session-scoped — not
    /// persisted across raum restarts.
    pub review_links: Mutex<HashMap<String, String>>,
    /// Cross-harness review feature: per-kind cache of available harness
    /// models, populated by `list_harness_models` and invalidated by
    /// `list_harness_models_refresh`. Holding the cache here (instead of
    /// re-spawning `opencode models` or re-reading `models_cache.json` on
    /// every picker open) keeps the picker snappy during the snap dance.
    pub models_cache: ModelsCache,
    /// Focus-gated webview liveness gate (ping/pong nonces + in-flight
    /// flag). Used by `commands::webview_health` to detect a WKWebView
    /// whose WebContent process was killed during screen lock and reload
    /// it instead of leaving a black, dead window.
    pub webview_health: crate::commands::webview_health::WebviewHealthState,
    /// Latches `true` once `bootstrap_rehydrate_sessions` has finished
    /// applying its plan AND the post-rehydrate reconcile has adopted every
    /// live-but-untracked tmux session. The orphan reaper's boot/timer/focus
    /// triggers wait on this (with a timeout) before running so a relaunch's
    /// `Focused(true)` reap cannot kill a surviving session in the window
    /// between launch and reattach — back when this was ungated, the focus
    /// reaper fired against an empty registry and destroyed live panes.
    /// A `watch` channel so waiters observe the already-`true` case without a
    /// race; hand out receivers via `rehydrate_done_tx.subscribe()`. The latch
    /// is flipped with `send_replace(true)` (see `latch_rehydrate_done` in
    /// `lib.rs`) rather than `send(true)`, because the boot rehydrate finishes
    /// while no long-lived receiver is parked here — and `watch::Sender::send`
    /// drops the new value when `receiver_count() == 0`. `send_replace` updates
    /// the stored value unconditionally, so `terminal_rehydrate_ready` (which
    /// reads `borrow()`) reflects the latch even for panes that poll after the
    /// `rehydrate:complete` event already fired.
    pub rehydrate_done_tx: tokio::sync::watch::Sender<bool>,
    /// macOS-only: retained `UNUserNotificationCenterDelegate` instance.
    /// Stored here because Objective-C will deallocate the delegate the
    /// moment its `Retained` ref count hits zero, which would silently
    /// stop click events from reaching the frontend. Set once during
    /// `.setup`; never cleared.
    #[cfg(target_os = "macos")]
    pub notification_delegate: Mutex<
        Option<objc2::rc::Retained<crate::notifications::delegate::RaumNotificationDelegate>>,
    >,
}

/// Per-session "last PTY output" clock.
///
/// The bridge's data callback runs once per coalesced output chunk — many
/// times a second per live pane — so the hot path must not take a global lock
/// or allocate. Each session gets an [`ActivitySlot`] (an `Arc<AtomicU64>`
/// holding millis since [`SessionActivity::origin`]) handed out once at bridge
/// setup; writing a stamp is then a single relaxed atomic store. The map is
/// locked only when a session is added or removed, plus a cheap Arc-clone
/// snapshot on each silence tick.
#[derive(Debug)]
pub struct SessionActivity {
    /// Process-start reference point. Stamps are millis relative to this so a
    /// plain `u64` atomic can stand in for a non-atomic `Instant`.
    origin: Instant,
    slots: Mutex<HashMap<Arc<str>, Arc<AtomicU64>>>,
}

/// Which sessions currently have no terminal in the webview to render them.
///
/// A parked pane (hidden long enough that the frontend dropped its xterm) still
/// needs its bridge: the output stream drives the silence heuristic, Codex OSC 9
/// notifications and pane-context refreshes. What it does not need is the bytes
/// themselves crossing IPC to be parsed by a terminal nobody is looking at — at
/// a dozen streaming agents that was most of the webview's CPU. The bridge's
/// data callback reads this flag once per chunk and skips the channel send.
///
/// There is no "resume": un-parking goes through `terminal_reattach`, which
/// opens a fresh bridge (clearing the flag) and replays tmux's current screen,
/// so a pane can never be left showing a stream with a hole in it.
#[derive(Debug, Default)]
pub struct OutputDelivery {
    parked: Mutex<HashMap<Arc<str>, Arc<AtomicBool>>>,
}

impl OutputDelivery {
    /// Get (or create) the flag for `session_id`. Bridges hold the result so
    /// the map lock is taken once per bridge, not once per output chunk.
    #[must_use]
    pub fn flag(&self, session_id: &str) -> Arc<AtomicBool> {
        match self.parked.lock() {
            Ok(mut parked) => parked
                .entry(Arc::from(session_id))
                .or_insert_with(|| Arc::new(AtomicBool::new(false)))
                .clone(),
            // Degrade to a detached "deliver everything" flag.
            Err(_) => Arc::new(AtomicBool::new(false)),
        }
    }

    /// Stop forwarding `session_id`'s output to the webview. Returns `false`
    /// when no bridge has registered the session (nothing to park).
    pub fn park(&self, session_id: &str) -> bool {
        let Ok(parked) = self.parked.lock() else {
            return false;
        };
        match parked.get(session_id) {
            Some(flag) => {
                flag.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// Forget a session that no longer exists.
    pub fn remove(&self, session_id: &str) {
        if let Ok(mut parked) = self.parked.lock() {
            parked.remove(session_id);
        }
    }
}

/// One session's activity stamp. Cheap to clone and lock-free to write.
#[derive(Clone, Debug)]
pub struct ActivitySlot {
    origin: Instant,
    cell: Arc<AtomicU64>,
}

impl ActivitySlot {
    /// Record "output just arrived". No lock, no allocation.
    pub fn touch(&self) {
        // 0 is reserved for "never stamped", so clamp elapsed millis up to 1.
        let ms = u64::try_from(self.origin.elapsed().as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        self.cell.store(ms, Ordering::Relaxed);
    }
}

impl SessionActivity {
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            slots: Mutex::new(HashMap::new()),
        }
    }

    /// Get (or create) the slot for `session_id`. Callers hold onto the result
    /// so the map lock is taken once per session, not once per output chunk.
    /// A poisoned map degrades to a detached slot rather than dropping output
    /// tracking entirely.
    #[must_use]
    pub fn slot(&self, session_id: &str) -> ActivitySlot {
        let cell = match self.slots.lock() {
            Ok(mut slots) => slots
                .entry(Arc::from(session_id))
                .or_insert_with(|| Arc::new(AtomicU64::new(0)))
                .clone(),
            Err(_) => {
                tracing::warn!(
                    session_id = %session_id,
                    "session_activity: slots lock poisoned; using detached slot"
                );
                Arc::new(AtomicU64::new(0))
            }
        };
        ActivitySlot {
            origin: self.origin,
            cell,
        }
    }

    /// Stamp `session_id` right now, creating its slot if needed. For the
    /// one-shot seeding paths; the hot path uses a cached [`ActivitySlot`].
    pub fn touch(&self, session_id: &str) {
        self.slot(session_id).touch();
    }

    pub fn remove(&self, session_id: &str) {
        if let Ok(mut slots) = self.slots.lock() {
            slots.remove(session_id);
        }
    }

    /// Last-output instant for every session that has produced output.
    /// The lock is held only for Arc clones + relaxed atomic loads.
    #[must_use]
    pub fn snapshot(&self) -> HashMap<Arc<str>, Instant> {
        let Ok(slots) = self.slots.lock() else {
            return HashMap::new();
        };
        slots
            .iter()
            .filter_map(|(id, cell)| {
                let ms = cell.load(Ordering::Relaxed);
                (ms != 0).then(|| (id.clone(), self.origin + Duration::from_millis(ms)))
            })
            .collect()
    }

    /// Test helper: has this session ever been stamped?
    #[cfg(test)]
    #[must_use]
    pub fn has(&self, session_id: &str) -> bool {
        self.slots.lock().is_ok_and(|slots| {
            slots
                .get(session_id)
                .is_some_and(|cell| cell.load(Ordering::Relaxed) != 0)
        })
    }
}

impl Default for SessionActivity {
    fn default() -> Self {
        Self::new()
    }
}

/// Snapshot of the most recent hook event, surfaced via
/// `hooks_diagnostics` so the Harness Health UI can answer "are hooks
/// actually firing?" without the user digging through logs.
#[derive(Clone, Debug)]
pub struct LastHook {
    pub at_unix: u64,
    pub harness: String,
    pub event: String,
}

impl Default for AppHandleState {
    fn default() -> Self {
        Self {
            config_store: Mutex::new(ConfigStore::default()),
            pending_cli_open: Mutex::new(None),
            tmux: Arc::new(TmuxManager::default()),
            terminals: Mutex::new(crate::commands::terminal::TerminalRegistry::default()),
            agents: Mutex::new(AgentRegistry::with_defaults()),
            agent_events: AgentEventBus::new(),
            git_watchers: Mutex::new(HashMap::new()),
            status_service: Mutex::new(None),
            github_pr: Mutex::new(None),
            review_gate: Mutex::new(None),
            github_repo: Mutex::new(None),
            event_socket: Mutex::new(None),
            harness_runtimes: HarnessRuntimeRegistry::new(),
            channel_event_tx: Mutex::new(None),
            session_activity: Arc::new(SessionActivity::new()),
            output_delivery: Arc::new(OutputDelivery::default()),
            session_cwds: crate::commands::terminal::SessionCwdTracker::default(),
            terminal_resize_locks: Mutex::new(HashMap::new()),
            last_hook_at: Arc::new(Mutex::new(None)),
            review_links: Mutex::new(HashMap::new()),
            models_cache: ModelsCache::default(),
            webview_health: crate::commands::webview_health::WebviewHealthState::default(),
            rehydrate_done_tx: tokio::sync::watch::channel(false).0,
            #[cfg(target_os = "macos")]
            notification_delegate: Mutex::new(None),
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn output_delivery_parks_only_sessions_a_bridge_registered() {
        let delivery = OutputDelivery::default();
        // No bridge ever asked for this session's flag: nothing to park, so
        // the frontend must keep its terminal.
        assert!(!delivery.park("ghost"));

        let flag = delivery.flag("live");
        assert!(!flag.load(Ordering::Relaxed));
        assert!(delivery.park("live"));
        assert!(flag.load(Ordering::Relaxed));

        // A reattach resolves the same flag and clears it — the only un-park.
        let reattached = delivery.flag("live");
        reattached.store(false, Ordering::Relaxed);
        assert!(!flag.load(Ordering::Relaxed));

        delivery.remove("live");
        assert!(!delivery.park("live"));
    }

    use super::*;

    /// Contract 2 backstop: `terminal_rehydrate_ready` reads
    /// `rehydrate_done_tx.borrow()`. The boot rehydrate flips the latch while no
    /// long-lived receiver is parked, so it must use `send_replace` — plain
    /// `send` drops the value when `receiver_count() == 0`, leaving the poll
    /// backstop permanently reading `false`. This pins the round-trip the dead
    /// receiver previously broke.
    #[test]
    fn rehydrate_latch_send_replace_is_observable_without_receivers() {
        let tx = tokio::sync::watch::channel(false).0;
        // No `subscribe()` is alive — exactly the boot-launch case.
        assert_eq!(tx.receiver_count(), 0);

        // Plain `send` is silently dropped with zero receivers (the dead bug)…
        let _ = tx.send(true);
        assert!(
            !*tx.borrow(),
            "watch::send with no receivers must NOT update the value (regression guard)",
        );

        // …but `send_replace` (what `latch_rehydrate_done` now uses) updates it
        // unconditionally, so the poll backstop sees `true`.
        tx.send_replace(true);
        assert!(
            *tx.borrow(),
            "after the latch, the value terminal_rehydrate_ready reads must be true",
        );
    }

    /// A freshly constructed `AppHandleState` reports the rehydrate latch as
    /// `false` (matches what `terminal_rehydrate_ready` returns before boot
    /// rehydrate completes) and flips to `true` via the same `send_replace`
    /// call `latch_rehydrate_done` makes.
    #[test]
    fn app_state_rehydrate_latch_defaults_false_then_latches_true() {
        let state = AppHandleState::default();
        assert!(
            !*state.rehydrate_done_tx.borrow(),
            "rehydrate latch must start false",
        );
        state.rehydrate_done_tx.send_replace(true);
        assert!(
            *state.rehydrate_done_tx.borrow(),
            "rehydrate latch must read true after the boot latch flips it",
        );
    }
}
