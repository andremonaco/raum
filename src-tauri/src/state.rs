//! Tauri-managed shared state. Wave 2 fills in TmuxManager / agent registry / etc.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use raum_core::provenance::Deliveries;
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
    /// What raum is about to type or launch into a session, recorded before
    /// it does, so the submission it becomes is not taken for the
    /// developer's typing (`raum_core::provenance`). Built from the config
    /// store's root; `raum session send` writes to the same directory.
    pub deliveries: Arc<Deliveries>,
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
    /// Agents currently writing a worktree setup script, by project.
    pub worktree_setup: crate::commands::worktree_setup::SetupRuns,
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
    /// Reattach (and Recover / self-heal) against close, per session — see
    /// [`SessionLifecycle`].
    pub session_lifecycle: SessionLifecycle,
    /// Last working directory each harness session reported through its
    /// hooks. Lets `commands::terminal::relocate` notice a session crossing
    /// into another worktree and move its pane along.
    pub session_cwds: crate::commands::terminal::SessionCwdTracker,
    /// Per-session resize/attach geometry gate. The native terminal's
    /// resizes (`resize_session`) and `terminal_reattach` both mutate the
    /// same tmux window size; serialize those operations per session so a
    /// live user drag cannot interleave with startup/recovery attach
    /// geometry.
    pub terminal_resize_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Cross-harness review feature: maps each reviewer session id to the
    /// session id it is reviewing. Populated by `start_review`, consumed by
    /// the frontend via the `review:linked` / `review:unlinked` Tauri events
    /// (the events carry the relationship; this map is mostly diagnostic
    /// and lets us clean up on session teardown). Session-scoped — not
    /// persisted across raum restarts.
    pub review_links: Mutex<HashMap<String, String>>,
    /// The commands each session's latest final reply asked its user to run
    /// (`commands::agent::suggest`). In memory only.
    pub suggested_commands: crate::commands::agent::SuggestedCommandsStore,
    pub(crate) command_runs: Arc<crate::commands::agent::CommandRuns>,
    /// Cross-harness review feature: per-kind cache of available harness
    /// models, filled in the background at launch and renewed in the
    /// background as it ages (`commands::agent::models`), so no picker waits
    /// for `opencode models` or a scan of the `claude` binary.
    pub models_cache: Arc<ModelsCache>,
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

/// Orders a session's reattach against its close, so a tab closed while its
/// pane reattaches, recovers or self-heals leaves no session behind
/// (`native/PLAN.md`, contract 9 (d)).
///
/// `terminal_reattach` — and so `terminal_respawn_dead` and
/// `terminal_self_heal`, which end in it — holds the session's [`lock`] for
/// its whole run, taken with `try_lock`: a second reattach of the session
/// meanwhile is refused (`reattach-in-flight`) rather than queued. A close
/// marks the session closing ([`begin_close`]), detaches it at once, then
/// takes the lock — waiting for a reattach in flight to finish — removes
/// whatever that reattach put back and kills the tmux session, and only
/// then ends the mark ([`end_close`]). While the mark is set a reattach
/// starts nothing, and whatever it would surface goes through
/// [`unless_closing`], which runs under the same mutex as [`begin_close`]:
/// an upsert is either sent before the close begins (so the close's
/// removal follows it) or not at all.
///
/// A finished close is remembered for [`CLOSED_MEMORY`], so the reconciler
/// never adopts a session whose close finished between its listing and its
/// check ([`is_closing_or_closed`]); ids are never reused. The quit flush
/// waits (bounded) for closes still under way ([`closes_settled`]).
///
/// [`lock`]: SessionLifecycle::lock
/// [`begin_close`]: SessionLifecycle::begin_close
/// [`end_close`]: SessionLifecycle::end_close
/// [`unless_closing`]: SessionLifecycle::unless_closing
/// [`is_closing_or_closed`]: SessionLifecycle::is_closing_or_closed
/// [`closes_settled`]: SessionLifecycle::closes_settled
#[derive(Debug, Default)]
pub struct SessionLifecycle {
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    closes: Mutex<Closes>,
    /// Notified when the last close under way ends.
    settled: tokio::sync::Notify,
}

/// How long a finished close is remembered ([`SessionLifecycle`]).
pub const CLOSED_MEMORY: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
struct Closes {
    /// Closes under way per session (two closes of one session may overlap;
    /// the mark holds until both are done).
    pending: HashMap<String, usize>,
    /// Sessions whose last close finished, and when.
    finished: HashMap<String, Instant>,
}

impl Closes {
    fn closing_or_closed(&self, session_id: &str) -> bool {
        self.pending.contains_key(session_id)
            || self
                .finished
                .get(session_id)
                .is_some_and(|at| at.elapsed() < CLOSED_MEMORY)
    }
}

impl SessionLifecycle {
    /// The session's lock; hold its guard across the whole operation.
    #[must_use]
    pub fn lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Drop locks nobody holds or waits on, so the map tracks sessions in
        // use rather than every session ever opened.
        if locks.len() > 64 {
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        locks.entry(session_id.to_string()).or_default().clone()
    }

    fn closes(&self) -> std::sync::MutexGuard<'_, Closes> {
        self.closes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A close of `session_id` starts.
    pub fn begin_close(&self, session_id: &str) {
        *self
            .closes()
            .pending
            .entry(session_id.to_string())
            .or_default() += 1;
    }

    /// A close of `session_id` has finished.
    pub fn end_close(&self, session_id: &str) {
        let mut closes = self.closes();
        let Some(count) = closes.pending.get_mut(session_id) else {
            return;
        };
        *count = count.saturating_sub(1);
        if *count > 0 {
            return;
        }
        closes.pending.remove(session_id);
        let now = Instant::now();
        closes
            .finished
            .retain(|_, at| now.saturating_duration_since(*at) < CLOSED_MEMORY);
        closes.finished.insert(session_id.to_string(), now);
        if closes.pending.is_empty() {
            self.settled.notify_waiters();
        }
    }

    /// Whether a close of `session_id` is under way.
    #[must_use]
    pub fn is_closing(&self, session_id: &str) -> bool {
        self.closes().pending.contains_key(session_id)
    }

    /// Whether a close of `session_id` is under way or finished within
    /// [`CLOSED_MEMORY`].
    #[must_use]
    pub fn is_closing_or_closed(&self, session_id: &str) -> bool {
        self.closes().closing_or_closed(session_id)
    }

    /// Run `surface` (an upsert, a ghost) unless a close of `session_id` is
    /// under way or finished within [`CLOSED_MEMORY`], holding the mutex
    /// [`Self::begin_close`] takes, so a close cannot begin between the check
    /// and `surface`: no upsert of a session follows the removal its close
    /// emits. `None` when skipped. `surface` must not call back into this
    /// lifecycle.
    pub fn unless_closing<T>(&self, session_id: &str, surface: impl FnOnce() -> T) -> Option<T> {
        let closes = self.closes();
        if closes.closing_or_closed(session_id) {
            return None;
        }
        let out = surface();
        drop(closes);
        Some(out)
    }

    /// Resolves once no close is under way (at once when none is).
    pub async fn closes_settled(&self) {
        loop {
            let notified = self.settled.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.closes().pending.is_empty() {
                return;
            }
            notified.await;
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

impl Default for AppHandleState {
    fn default() -> Self {
        let config_store = ConfigStore::default();
        Self {
            deliveries: Arc::new(Deliveries::new(&config_store.root)),
            config_store: Mutex::new(config_store),
            pending_cli_open: Mutex::new(None),
            tmux: Arc::new(TmuxManager::default()),
            terminals: Mutex::new(crate::commands::terminal::TerminalRegistry::default()),
            agents: Mutex::new(AgentRegistry::with_defaults()),
            agent_events: AgentEventBus::new(),
            git_watchers: Mutex::new(HashMap::new()),
            status_service: Mutex::new(None),
            github_pr: Mutex::new(None),
            review_gate: Mutex::new(None),
            worktree_setup: crate::commands::worktree_setup::SetupRuns::default(),
            github_repo: Mutex::new(None),
            event_socket: Mutex::new(None),
            harness_runtimes: HarnessRuntimeRegistry::new(),
            channel_event_tx: Mutex::new(None),
            session_activity: Arc::new(SessionActivity::new()),
            session_lifecycle: SessionLifecycle::default(),
            session_cwds: crate::commands::terminal::SessionCwdTracker::default(),
            terminal_resize_locks: Mutex::new(HashMap::new()),
            review_links: Mutex::new(HashMap::new()),
            suggested_commands: crate::commands::agent::SuggestedCommandsStore::default(),
            command_runs: Arc::default(),
            models_cache: Arc::new(ModelsCache::default()),
            webview_health: crate::commands::webview_health::WebviewHealthState::default(),
            rehydrate_done_tx: tokio::sync::watch::channel(false).0,
            notification_delegate: Mutex::new(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One lock per session, the same one for every caller; the closing mark
    /// holds until every close that set it has ended.
    #[test]
    fn session_lifecycle_locks_per_session_and_counts_closes() {
        let lifecycle = SessionLifecycle::default();
        let a = lifecycle.lock("raum-a");
        assert!(Arc::ptr_eq(&a, &lifecycle.lock("raum-a")));
        assert!(!Arc::ptr_eq(&a, &lifecycle.lock("raum-b")));

        assert!(!lifecycle.is_closing("raum-a"));
        lifecycle.begin_close("raum-a");
        lifecycle.begin_close("raum-a");
        assert!(lifecycle.is_closing("raum-a"));
        assert!(!lifecycle.is_closing("raum-b"));
        lifecycle.end_close("raum-a");
        assert!(lifecycle.is_closing("raum-a"), "one close still running");
        lifecycle.end_close("raum-a");
        assert!(!lifecycle.is_closing("raum-a"));
        // An end without a begin changes nothing.
        lifecycle.end_close("raum-a");
        assert!(!lifecycle.is_closing("raum-a"));
    }

    /// A finished close is remembered, so the reconciler never adopts a
    /// session whose close finished after its listing (review 8, M3).
    #[test]
    fn a_finished_close_is_remembered() {
        let lifecycle = SessionLifecycle::default();
        assert!(!lifecycle.is_closing_or_closed("raum-gone"));
        lifecycle.begin_close("raum-gone");
        assert!(lifecycle.is_closing_or_closed("raum-gone"), "under way");
        lifecycle.end_close("raum-gone");
        assert!(!lifecycle.is_closing("raum-gone"));
        assert!(lifecycle.is_closing_or_closed("raum-gone"), "finished");
        assert!(!lifecycle.is_closing_or_closed("raum-other"));
    }

    /// Surfacing runs only while no close is under way, and a close cannot
    /// begin while it runs (review 8, M4).
    #[test]
    fn surfacing_is_atomic_with_the_closing_check() {
        let lifecycle = Arc::new(SessionLifecycle::default());
        assert_eq!(lifecycle.unless_closing("raum-s", || 7), Some(7));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let surfacing = {
            let lifecycle = lifecycle.clone();
            std::thread::spawn(move || {
                lifecycle.unless_closing("raum-s", || {
                    entered_tx.send(()).expect("entered");
                    release_rx.recv().expect("release");
                })
            })
        };
        entered_rx.recv().expect("surfacing started");
        let closer = {
            let lifecycle = lifecycle.clone();
            std::thread::spawn(move || lifecycle.begin_close("raum-s"))
        };
        std::thread::sleep(Duration::from_millis(20));
        assert!(!closer.is_finished(), "the close waits for the surfacing");
        release_tx.send(()).expect("release");
        assert_eq!(surfacing.join().expect("surfacing"), Some(()));
        closer.join().expect("closer");
        assert_eq!(lifecycle.unless_closing("raum-s", || 7), None);
        lifecycle.end_close("raum-s");
        assert_eq!(
            lifecycle.unless_closing("raum-s", || 7),
            None,
            "nor after the close"
        );
    }

    /// The quit flush's wait: at once with no close, otherwise when the last
    /// one ends (review 8, M2).
    #[tokio::test]
    async fn closes_settle_when_the_last_one_ends() {
        let lifecycle = Arc::new(SessionLifecycle::default());
        tokio::time::timeout(Duration::from_millis(100), lifecycle.closes_settled())
            .await
            .expect("no close: settled at once");
        lifecycle.begin_close("raum-x");
        lifecycle.begin_close("raum-y");
        let waiter = {
            let lifecycle = lifecycle.clone();
            tokio::spawn(async move { lifecycle.closes_settled().await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        lifecycle.end_close("raum-x");
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiter.is_finished(), "raum-y is still closing");
        lifecycle.end_close("raum-y");
        tokio::time::timeout(Duration::from_secs(2), waiter)
            .await
            .expect("settled")
            .expect("waiter");
    }

    /// A close waits for a reattach that holds the lock, and a reattach that
    /// comes after a close has begun sees the mark.
    #[tokio::test]
    async fn a_close_waits_for_the_reattach_in_flight() {
        let lifecycle = Arc::new(SessionLifecycle::default());
        let reattach_lock = lifecycle.lock("raum-c");
        let reattaching = reattach_lock.lock().await;
        lifecycle.begin_close("raum-c");
        let closer = {
            let lifecycle = lifecycle.clone();
            tokio::spawn(async move {
                let lock = lifecycle.lock("raum-c");
                let _held = lock.lock().await;
                lifecycle.end_close("raum-c");
            })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!closer.is_finished(), "the close waits for the reattach");
        assert!(
            lifecycle.is_closing("raum-c"),
            "the reattach sees the close"
        );
        drop(reattaching);
        closer.await.expect("closer");
        assert!(!lifecycle.is_closing("raum-c"));
    }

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
