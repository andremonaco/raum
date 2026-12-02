//! Per-project `.git/HEAD` + index watcher. Emits `worktree-branches-changed`
//! on HEAD touches so the UI refreshes branch badges without polling, and
//! forwards both HEAD and index touches to the worktree status service so
//! commits/stages typed into a pane terminal refresh the sidebar promptly. A
//! HEAD touch is a branch switch, so it also asks the GitHub PR service to
//! re-read once: the pull-request chip must not keep showing the old branch's
//! pull request until the next poll.
//!
//! It also watches the remote-tracking refs under `<root>/.git/refs/remotes/`
//! and `packed-refs`. A push from a pane rewrites the remote-tracking ref,
//! which is the cheapest possible "I just pushed" signal — no GitHub round
//! trip — and it nudges the PR service so the pull-request chip jumps into its
//! hot tick instead of waiting up to five minutes for the next poll. The same
//! pulse reaches the status service as a `RemoteRefs` refresh, because
//! ahead/behind (from `git status --branch`) move with every push and fetch.
//! Only `origin` pulses; another remote's refs are ignored. A repo that has
//! never fetched has no `refs/remotes/` yet: then `refs/` is watched so the
//! first push or fetch, which creates it, still pulses, and every remote pulse
//! re-syncs the watch set so the next one is watched in place.
//!
//! And it watches `<root>/.git/worktrees/` itself: an entry appearing or
//! vanishing there is a worktree created or removed by *anything* — the
//! `raum worktree create` CLI an agent runs in a pane (a separate process, so
//! the in-app `worktree_create` rescan never happens), or a plain
//! `git worktree add`. That pulse re-syncs the watch set and emits
//! `worktree-branches-changed` so the sidebar lists the worktree right away.
//!
//! Watches `<root>/.git/` (main project) plus every
//! `<root>/.git/worktrees/*/` (linked worktrees) non-recursively — only
//! `refs/remotes/` is recursive, since slashed branch names nest there (see
//! [`discover_watch_dirs`]) — filtering notify events by filename to only
//! pulse on HEAD or `index` touches
//! (`index.lock` is deliberately ignored — it churns while git is *working*;
//! the rename onto `index` is the done signal). We watch the *directory*
//! rather than the HEAD file itself because git rewrites HEAD with an atomic
//! rename — on macOS FSEvents this invalidates per-file watches after the
//! first checkout, so subsequent branch switches were silent. Dir inodes
//! stay stable across the rename. FS events are coalesced inside a debounce
//! window before a single event is emitted to the webview.
//!
//! Exactly one watcher runs at a time: the one for the *active* project (see
//! [`set_active_project`]). An FSEvents/inotify stream plus a supervisor task
//! per registered project is real, permanent cost for repos nobody is looking
//! at; a backgrounded project simply has no live watch until it is activated
//! again, at which point the sidebar's fresh status subscriptions seed its
//! diffstats and [`set_active_project`]'s catch-up event re-fetches its
//! worktree/branch list.
//!
//! The watcher self-heals under fd pressure. When the FSEvents stream starts
//! returning errors (typically `EMFILE` once the rest of the app exhausts
//! descriptors) two things happen so we don't degrade silently or spam the
//! log: error reporting is rate-limited per error string (one WARN per
//! 60 s window plus a single suppression-count INFO at the end of the
//! window), and a supervisor task drops + rebuilds the underlying
//! `RecommendedWatcher` once errors persist for `REBUILD_AFTER_SUSTAINED_ERRORS`
//! with no successful events. If the rebuild itself fails it backs off
//! exponentially up to `REBUILD_BACKOFF_CEILING`. The previous behaviour
//! emitted ~80 identical WARNs/min and never recovered without an app
//! restart.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::json;
use tauri::{AppHandle, Emitter, Runtime};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use super::notify_watch::{ErrorRateMap, HealthState, SUPERVISOR_TICK, emit_rate_limited_error};
use crate::commands::worktree::{RefreshCause, StatusPulse};
use crate::state::AppHandleState;

/// Git checkout writes multiple files (HEAD, index, packed-refs) in quick
/// succession. Coalesce the burst so we emit one frontend event per switch.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// What a filtered notify event touched. `Head` identifies a branch switch
/// (emits `worktree-branches-changed` + status pulse + PR re-read); `Index` is
/// a commit/stage/reset from any git client (status pulse only); `Remote` is a
/// remote-tracking ref move, i.e. a push or fetch (PR push pulse, a
/// `RemoteRefs` status pulse — nothing local changed, but ahead/behind did —
/// and a watch-set rescan, since the first one creates `refs/remotes/`);
/// `Worktrees` is a linked worktree added or removed (watch-set rescan +
/// `worktree-branches-changed`, which makes the frontend re-list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PulseKind {
    Head,
    Index,
    Remote,
    Worktrees,
}

/// Holds the current `RecommendedWatcher` plus the dirs it's watching (each
/// with the mode it is watched in), so the supervisor can swap the watcher out
/// without disturbing anything else. `root` lives here too so rebuilds and
/// rescans share one source of truth.
struct Inner {
    watcher: RecommendedWatcher,
    watched: WatchSet,
    root: PathBuf,
}

/// Every watched dir and its mode — see [`discover_watch_dirs`].
type WatchSet = HashMap<PathBuf, RecursiveMode>;

pub struct GitHeadWatcher {
    /// Aborted in `Drop`. Declared first so it's dropped first — the
    /// supervisor holds clones of `inner` / `pulse_tx`, and aborting it
    /// before those fields are dropped avoids a transient race with the
    /// rebuild path during teardown.
    supervisor: tauri::async_runtime::JoinHandle<()>,
    /// Dropping this end closes the channel and shuts down the debounce
    /// task. The supervisor holds a clone for handing to rebuilt watchers;
    /// once the abort lands those clones are released too.
    _pulse_tx: mpsc::UnboundedSender<PulseKind>,
    inner: Arc<Mutex<Inner>>,
    /// Set in `Drop`, checked by the supervisor every tick. `abort()` alone
    /// only takes effect at the task's next await point, so a supervisor that
    /// is mid-tick could still rebuild — and resurrect — a watcher this
    /// project just stopped.
    stopped: Arc<AtomicBool>,
}

impl Drop for GitHeadWatcher {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.supervisor.abort();
    }
}

impl GitHeadWatcher {
    /// Start a watcher for `slug` rooted at `root`. Returns `Err` only when
    /// the OS refuses to create a watcher at all; individual path watch
    /// failures are logged and skipped so a missing worktree HEAD never
    /// blocks startup.
    ///
    /// `status_pulse`: optional sender into the worktree status service. HEAD
    /// and index touches forward there after the debounce as `WatcherPulse`,
    /// remote-ref moves as `RemoteRefs`; `None` (service bootstrap failed)
    /// degrades to branch-badge and PR events only.
    pub fn start<R: Runtime>(
        slug: String,
        root: &Path,
        app: AppHandle<R>,
        status_pulse: Option<mpsc::UnboundedSender<StatusPulse>>,
    ) -> notify::Result<Self> {
        let (pulse_tx, mut pulse_rx) = mpsc::unbounded_channel::<PulseKind>();
        let error_state = Arc::new(Mutex::new(ErrorRateMap::default()));
        let health = Arc::new(Mutex::new(HealthState::default()));

        let (watcher, watched) = build_watcher(
            slug.clone(),
            root,
            pulse_tx.clone(),
            error_state.clone(),
            health.clone(),
        )?;

        let inner = Arc::new(Mutex::new(Inner {
            watcher,
            watched,
            root: root.to_path_buf(),
        }));

        // Debounce + emit task. Coalesce a burst of git activity (HEAD,
        // index, packed-refs touched in rapid succession during a
        // checkout) into a single frontend event per switch. HEAD touches
        // emit the branch event; every burst but a pure worktree-set change
        // forwards one status pulse.
        let emit_slug = slug.clone();
        let emit_app = app.clone();
        // Weak: the watcher's callback owns a `pulse_tx` clone, so a strong
        // `inner` here would keep the channel — and this task — alive forever.
        let emit_inner = Arc::downgrade(&inner);
        tauri::async_runtime::spawn(async move {
            while let Some(first) = pulse_rx.recv().await {
                let mut saw_head = first == PulseKind::Head;
                let mut saw_local = matches!(first, PulseKind::Head | PulseKind::Index);
                let mut saw_remote = first == PulseKind::Remote;
                let mut saw_worktrees = first == PulseKind::Worktrees;
                let deadline = tokio::time::Instant::now() + DEBOUNCE;
                loop {
                    tokio::select! {
                        maybe = pulse_rx.recv() => {
                            match maybe {
                                Some(kind) => {
                                    saw_head |= kind == PulseKind::Head;
                                    saw_local |= matches!(kind, PulseKind::Head | PulseKind::Index);
                                    saw_remote |= kind == PulseKind::Remote;
                                    saw_worktrees |= kind == PulseKind::Worktrees;
                                }
                                None => return,
                            }
                        }
                        () = tokio::time::sleep_until(deadline) => break,
                    }
                }
                // A worktree appeared or vanished outside the app, or a remote
                // ref moved (the first push/fetch creates `refs/remotes/`): re-sync
                // the watch set before telling anyone, so a HEAD or ref written
                // after this point is still caught. A rescan whose layout is
                // unchanged touches no watch, so the common push costs a few
                // `stat`s.
                if (saw_worktrees || saw_remote)
                    && let Some(inner) = emit_inner.upgrade()
                {
                    rescan_inner(&inner, None);
                }
                if saw_head || saw_worktrees {
                    if let Err(e) =
                        emit_app.emit("worktree-branches-changed", json!({ "slug": emit_slug }))
                    {
                        warn!(slug = %emit_slug, error = %e, "worktree-branches-changed emit failed");
                    }
                }
                // A local write may have changed anything, stashes included; a
                // remote-ref move only shifted ahead/behind. One pulse per
                // burst — the local one covers ahead/behind too.
                let cause = if saw_local {
                    Some(RefreshCause::WatcherPulse)
                } else if saw_remote {
                    Some(RefreshCause::RemoteRefs)
                } else {
                    None
                };
                if let (Some(cause), Some(tx)) = (cause, &status_pulse) {
                    let _ = tx.send(StatusPulse {
                        slug: emit_slug.clone(),
                        cause,
                    });
                }
                if saw_remote || saw_head {
                    github_pr_pulse(&emit_app, &emit_slug, saw_remote, saw_head);
                }
            }
        });

        // Supervisor: notice when the watcher has been erroring for ≥30 s
        // with no successful event, drop it, and re-create. Backs off if
        // the rebuild itself fails (typically also EMFILE).
        let stopped = Arc::new(AtomicBool::new(false));
        let supervisor = tauri::async_runtime::spawn(supervise_watcher(
            slug,
            inner.clone(),
            pulse_tx.clone(),
            error_state,
            health,
            stopped.clone(),
        ));

        Ok(Self {
            supervisor,
            _pulse_tx: pulse_tx,
            inner,
            stopped,
        })
    }

    /// Re-sync the watch set against the current on-disk layout. Called
    /// after `worktree_create` / `worktree_remove` so newly-added worktree
    /// HEADs are watched and stale ones are dropped.
    pub fn rescan(&self, root: &Path) {
        rescan_inner(&self.inner, Some(root));
    }
}

/// Re-sync `inner`'s watch set against the on-disk layout. `root`: a new
/// canonical root to adopt (the command path), or `None` to keep the stored
/// one (the watcher's own worktree-added/removed pulse).
fn rescan_inner(inner: &Mutex<Inner>, root: Option<&Path>) {
    let mut inner = match inner.lock() {
        Ok(g) => g,
        Err(e) => {
            warn!(error = %e, "git_watcher: rescan: inner mutex poisoned");
            return;
        }
    };
    // Update the canonical root so the supervisor's rebuild path uses
    // the same source of truth as rescan.
    if let Some(root) = root {
        inner.root = root.to_path_buf();
    }

    // A path counts as watched only in the mode it should be watched in: a
    // mode change unwatches it as stale, then re-adds it in the new mode.
    let fresh = discover_watch_dirs(&inner.root);
    let stale: Vec<PathBuf> = inner
        .watched
        .iter()
        .filter(|(p, mode)| fresh.get(*p) != Some(*mode))
        .map(|(p, _)| p.clone())
        .collect();
    for path in stale {
        let _ = inner.watcher.unwatch(&path);
        inner.watched.remove(&path);
    }
    let to_add: Vec<(PathBuf, RecursiveMode)> = fresh
        .into_iter()
        .filter(|(p, _)| !inner.watched.contains_key(p))
        .collect();
    for (path, mode) in to_add {
        if watch_dir(&mut inner.watcher, &path, mode) {
            inner.watched.insert(path, mode);
        }
    }
}

/// Watch one dir, logging the outcome. A failure is skipped, never fatal: a
/// missing worktree dir must not block the rest of the watch set.
fn watch_dir(watcher: &mut RecommendedWatcher, path: &Path, mode: RecursiveMode) -> bool {
    match watcher.watch(path, mode) {
        Ok(()) => {
            debug!(path = %path.display(), ?mode, "git_watcher: added watch");
            true
        }
        Err(e) => {
            warn!(path = %path.display(), error = %e, "git_watcher: watch failed");
            false
        }
    }
}

/// Scope the live `.git` watcher to `slug` — the project the user currently
/// has selected — stopping every other project's watcher. `None` (no project
/// selected) stops all of them.
///
/// Diffstats need no catch-up pulse from here: switching mounts that project's
/// sidebar rows, and each new status subscription seeds an immediate recompute
/// in the status service (see `set_subscriptions`). *Branch names* do: while
/// the project was backgrounded it had no watcher, so a checkout/merge inside
/// it emitted nothing, and the frontend's worktree-list cache is only
/// invalidated by `worktree-branches-changed`. So we emit one for the
/// newly-activated slug.
pub fn set_active_project<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppHandleState,
    slug: Option<&str>,
) {
    // Resolve the root before touching the watcher map — the config store has
    // its own lock and holding both at once invites a deadlock.
    let target = slug.and_then(|slug| {
        let store = state.config_store.lock().ok()?;
        let project = store.read_project(slug).ok().flatten()?;
        Some((project.slug, project.root_path))
    });
    let status_pulse = state
        .status_service
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(|svc| svc.pulse_sender()));

    let Ok(mut watchers) = state.git_watchers.lock() else {
        warn!("git_watcher: set_active_project: git_watchers lock poisoned");
        return;
    };
    // Dropping the removed entries stops their streams and supervisors.
    if !retain_only(&mut watchers, target.as_ref().map(|(s, _)| s.as_str())) {
        return;
    }
    let Some((slug, root)) = target else { return };
    match GitHeadWatcher::start(slug.clone(), &root, app.clone(), status_pulse) {
        Ok(w) => {
            info!(id = %slug, "git_watcher: started");
            watchers.insert(slug.clone(), w);
        }
        Err(e) => warn!(id = %slug, error = %e, "git_watcher: start failed"),
    }
    // Catch-up after the watcher is live, so a checkout landing right now is
    // either included in the refetch or caught by the watcher — never both
    // missed. Emitted on failed starts too: the list is stale either way.
    if let Err(e) = app.emit("worktree-branches-changed", json!({ "slug": slug })) {
        warn!(slug = %slug, error = %e, "worktree-branches-changed emit failed");
    }
}

/// Drop every entry except `keep`, returning whether `keep` still needs a
/// watcher started. Generic over the value so the switch policy is testable
/// without an FSEvents stream.
fn retain_only<V>(watchers: &mut HashMap<String, V>, keep: Option<&str>) -> bool {
    watchers.retain(|slug, _| Some(slug.as_str()) == keep);
    keep.is_some_and(|k| !watchers.contains_key(k))
}

/// Build a `RecommendedWatcher` and watch every dir from
/// `discover_watch_dirs(root)`, each in its own mode. The closure classifies
/// HEAD/index/remote-ref/worktree-set touches into pulses for the debounce
/// task, updates `health` for the supervisor, and routes errors through the
/// rate-limited reporter. Used by both initial start and the supervisor's
/// rebuild path so the two paths can't drift.
fn build_watcher(
    slug: String,
    root: &Path,
    pulse_tx: mpsc::UnboundedSender<PulseKind>,
    error_state: Arc<Mutex<ErrorRateMap>>,
    health: Arc<Mutex<HealthState>>,
) -> notify::Result<(RecommendedWatcher, WatchSet)> {
    let cb_slug = slug;
    let cb_pulse = pulse_tx;
    let cb_error = error_state;
    let cb_health = health;

    let mut watcher =
        notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(ev) => {
                if let Ok(mut h) = cb_health.lock() {
                    h.record_ok();
                }
                if matches!(
                    ev.kind,
                    EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_)
                ) {
                    if event_touches_head(&ev) {
                        let _ = cb_pulse.send(PulseKind::Head);
                    } else if event_touches_index(&ev) {
                        let _ = cb_pulse.send(PulseKind::Index);
                    } else if event_touches_remote_ref(&ev) {
                        let _ = cb_pulse.send(PulseKind::Remote);
                    } else if event_touches_worktree_set(&ev) {
                        let _ = cb_pulse.send(PulseKind::Worktrees);
                    }
                }
            }
            Err(e) => {
                if let Ok(mut h) = cb_health.lock() {
                    h.record_err(Instant::now());
                }
                emit_rate_limited_error(&cb_error, "git_watcher", &cb_slug, &e);
            }
        })?;

    let mut watched = WatchSet::new();
    for (path, mode) in discover_watch_dirs(root) {
        if watch_dir(&mut watcher, &path, mode) {
            watched.insert(path, mode);
        }
    }
    Ok((watcher, watched))
}

/// Long-running supervisor: every [`SUPERVISOR_TICK`], rebuild the watcher when
/// it has been erroring long enough (see [`HealthState::rebuild_due`]). On
/// rebuild failure (typically also EMFILE), back off exponentially before the
/// next attempt.
async fn supervise_watcher(
    slug: String,
    inner: Arc<Mutex<Inner>>,
    pulse_tx: mpsc::UnboundedSender<PulseKind>,
    error_state: Arc<Mutex<ErrorRateMap>>,
    health: Arc<Mutex<HealthState>>,
    stopped: Arc<AtomicBool>,
) {
    let mut tick = tokio::time::interval(SUPERVISOR_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Skip the immediate first tick — interval fires once at start.
    tick.tick().await;
    loop {
        tick.tick().await;
        // The watcher was stopped (project deactivated / removed): never
        // rebuild it, and release our `inner` clone so the OS stream goes away.
        if stopped.load(Ordering::Relaxed) {
            return;
        }

        let now = Instant::now();
        let dropped_errors = {
            let Ok(h) = health.lock() else { continue };
            match h.rebuild_due(now) {
                Some(n) => n,
                None => continue,
            }
        };

        // Snapshot the root outside the watcher-construction call so we don't
        // hold the inner lock while notify creates its FSEvents stream.
        let root = match inner.lock() {
            Ok(g) => g.root.clone(),
            Err(_) => continue,
        };

        match build_watcher(
            slug.clone(),
            &root,
            pulse_tx.clone(),
            error_state.clone(),
            health.clone(),
        ) {
            Ok((new_watcher, new_watched)) => {
                if let Ok(mut g) = inner.lock() {
                    g.watcher = new_watcher;
                    g.watched = new_watched;
                }
                if let Ok(mut h) = health.lock() {
                    h.mark_rebuilt();
                }
                info!(
                    id = %slug,
                    dropped_errors = dropped_errors,
                    "git_watcher: rebuilt watcher after sustained errors",
                );
            }
            Err(e) => {
                if let Ok(mut h) = health.lock() {
                    let (attempt, backoff) = h.defer_rebuild(now);
                    warn!(
                        id = %slug,
                        error = %e,
                        attempt = attempt,
                        retry_in_secs = backoff.as_secs(),
                        "git_watcher: rebuild failed, backing off",
                    );
                }
            }
        }
    }
}

/// Collect every directory the watcher cares about, with the mode to watch it
/// in — the main `<root>/.git/` (keyed on having a `HEAD`), `<root>/.git/worktrees/`
/// itself (entries appearing/vanishing = worktrees added/removed) plus
/// `<root>/.git/worktrees/<id>/` for each linked worktree, plus the
/// remote-tracking refs. A linked worktree's dir is watched even before its
/// `HEAD` exists: `git worktree add` creates the dir first, and a rescan
/// landing in that gap must still catch the HEAD write.
///
/// Everything is watched non-recursively except `refs/remotes/`: a branch
/// named `feat/x` lives at `refs/remotes/origin/feat/x`, and notify's FSEvents
/// backend drops every event whose parent is not the watched dir itself for a
/// non-recursive watch, so a push of a slashed branch would pulse nothing.
/// Watching `refs/remotes/` rather than `refs/remotes/origin/` also sees
/// `origin/` itself appear (first fetch, or after `git pack-refs` pruned it).
/// When `refs/remotes/` does not exist yet (a remote added but never
/// fetched), `refs/` is watched non-recursively instead — never recursively,
/// so local branch churn under `refs/heads/` stays out of the callback — and
/// `refs/remotes/` appearing there is itself a remote pulse, whose rescan
/// swaps in the recursive watch.
fn discover_watch_dirs(root: &Path) -> WatchSet {
    let mut dirs = WatchSet::new();
    let git_dir = resolve_git_dir(root);
    if git_dir.join("HEAD").is_file() {
        dirs.insert(git_dir.clone(), RecursiveMode::NonRecursive);
    }
    let refs = git_dir.join("refs");
    let remotes = refs.join("remotes");
    if remotes.is_dir() {
        dirs.insert(remotes, RecursiveMode::Recursive);
    } else if refs.is_dir() {
        dirs.insert(refs, RecursiveMode::NonRecursive);
    }
    let worktrees = git_dir.join("worktrees");
    if let Ok(entries) = std::fs::read_dir(&worktrees) {
        dirs.insert(worktrees, RecursiveMode::NonRecursive);
        for entry in entries.flatten() {
            let dir = entry.path();
            if dir.is_dir() {
                dirs.insert(dir, RecursiveMode::NonRecursive);
            }
        }
    }
    dirs
}

/// True for `refs/remotes/` itself and anything below it. Remote-tracking refs
/// are named after remote branches, so a file there can be called `HEAD`
/// (`origin/HEAD`), `index` or `worktrees`; only [`event_touches_remote_ref`]
/// may classify such a path.
fn in_remote_refs(p: &Path) -> bool {
    let s = p.to_string_lossy();
    s.ends_with("/refs/remotes") || s.contains("/refs/remotes/")
}

/// True when the event is an entry appearing in or vanishing from
/// `.git/worktrees/` — a linked worktree added or removed — or that directory
/// itself being created (first worktree) or deleted (last one pruned). Files
/// *inside* a worktree's git dir don't match; HEAD and index there are
/// classified before this is consulted.
fn event_touches_worktree_set(ev: &notify::Event) -> bool {
    ev.paths.iter().any(|p| {
        let is_worktrees = |d: &Path| d.file_name().is_some_and(|n| n == "worktrees");
        !in_remote_refs(p) && (is_worktrees(p) || p.parent().is_some_and(is_worktrees))
    })
}

/// True when any of the event's paths points at a file named `HEAD`. Dir
/// watches fire for every file touched inside `.git/` (index, ORIG_HEAD,
/// packed-refs, etc.); HEAD is the one that identifies the branch.
fn event_touches_head(ev: &notify::Event) -> bool {
    ev.paths
        .iter()
        .any(|p| !in_remote_refs(p) && p.file_name().is_some_and(|n| n == "HEAD"))
}

/// True when any of the event's paths points at a file named exactly
/// `index` — a commit/stage/reset finished (git renames the new index into
/// place). `index.lock` is deliberately excluded: it churns while git is
/// still working, and our own status recomputes run with
/// `GIT_OPTIONAL_LOCKS=0` so they never touch either file.
fn event_touches_index(ev: &notify::Event) -> bool {
    ev.paths
        .iter()
        .any(|p| !in_remote_refs(p) && p.file_name().is_some_and(|n| n == "index"))
}

/// True when the event touched an `origin` remote-tracking ref: a loose ref
/// under `refs/remotes/origin/` (including the nested dirs a branch name with
/// a slash creates), the `origin/` dir itself, `refs/remotes/` appearing or
/// vanishing (the first fetch/push creates it, and only its creation is
/// visible from the `refs/` fallback watch), or the `packed-refs` file a
/// fetch rewrites wholesale. Another remote's refs (`upstream/…`, or
/// `origin-fork/…`) do not match.
fn event_touches_remote_ref(ev: &notify::Event) -> bool {
    ev.paths.iter().any(|p| {
        let s = p.to_string_lossy();
        p.file_name().is_some_and(|n| n == "packed-refs")
            || s.ends_with("/refs/remotes")
            || s.ends_with("/refs/remotes/origin")
            || s.contains("/refs/remotes/origin/")
    })
}

/// Tell the GitHub PR service what a debounced burst saw, so every subscribed
/// worktree of this project re-reads its pull request now rather than on its
/// next tick. `pushed` (a remote-tracking ref moved) is a push: re-read, then
/// follow the pull request while CI reacts. `switched` (a HEAD touch) is a
/// branch switch: re-read once, so the chip stops showing the old branch's
/// pull request. Both share one root resolution. A no-op when the service
/// never started; an unresolvable root falls open to every subscribed path
/// (see `GithubPrService::trigger_project`).
fn github_pr_pulse<R: Runtime>(app: &AppHandle<R>, slug: &str, pushed: bool, switched: bool) {
    use tauri::Manager;

    let Some(state) = app.try_state::<AppHandleState>() else {
        return;
    };
    let Some(svc) = crate::commands::github::pr_service::service_handle(&state) else {
        return;
    };
    let root = state
        .config_store
        .lock()
        .ok()
        .and_then(|store| store.read_project(slug).ok().flatten())
        .and_then(|project| crate::commands::worktree::main_repo_root(&project.root_path));
    if pushed {
        svc.trigger_project(root.as_deref());
    }
    if switched {
        svc.branch_changed(root.as_deref());
    }
}

/// Resolve `<root>/.git` to its actual directory. A plain `.git` directory is
/// returned as-is; a `.git` file (submodule / linked worktree edge case) is
/// parsed for its `gitdir:` pointer.
fn resolve_git_dir(root: &Path) -> PathBuf {
    let git = root.join(".git");
    if git.is_dir() {
        return git;
    }
    if git.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&git) {
            if let Some(rest) = raw.strip_prefix("gitdir:") {
                let p = PathBuf::from(rest.trim());
                return if p.is_absolute() { p } else { root.join(p) };
            }
        }
    }
    git
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn discover_watch_dirs_finds_main_and_worktrees() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let git = root.join(".git");
        std::fs::create_dir_all(git.join("worktrees/feat-a")).unwrap();
        std::fs::create_dir_all(git.join("worktrees/feat-b")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            git.join("worktrees/feat-a/HEAD"),
            "ref: refs/heads/feat-a\n",
        )
        .unwrap();
        std::fs::write(
            git.join("worktrees/feat-b/HEAD"),
            "ref: refs/heads/feat-b\n",
        )
        .unwrap();

        let dirs = discover_watch_dirs(root);
        assert_eq!(dirs.len(), 4);
        for dir in [
            git.clone(),
            git.join("worktrees"),
            git.join("worktrees/feat-a"),
            git.join("worktrees/feat-b"),
        ] {
            assert_eq!(
                dirs.get(&dir),
                Some(&RecursiveMode::NonRecursive),
                "{dir:?}"
            );
        }
    }

    #[test]
    fn discover_watch_dirs_watches_worktree_before_its_head_exists() {
        // `git worktree add` briefly creates the dir before writing HEAD; a
        // rescan landing in that gap must watch the dir so the HEAD write
        // still pulses.
        let dir = tempdir().unwrap();
        let root = dir.path();
        let git = root.join(".git");
        std::fs::create_dir_all(git.join("worktrees/half-done")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let dirs = discover_watch_dirs(root);
        assert_eq!(dirs.len(), 3);
        assert!(dirs.contains_key(&git));
        assert!(dirs.contains_key(&git.join("worktrees")));
        assert!(dirs.contains_key(&git.join("worktrees/half-done")));
    }

    #[test]
    fn worktree_set_events_match_entries_not_their_contents() {
        let ev = |path: &str| {
            notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::Any))
                .add_path(PathBuf::from(path))
        };
        // A worktree added/removed, and the first/last one (the dir itself).
        assert!(event_touches_worktree_set(&ev(
            "/repo/.git/worktrees/feat-a"
        )));
        assert!(event_touches_worktree_set(&ev("/repo/.git/worktrees")));
        // Churn inside a worktree's git dir is not a membership change.
        assert!(!event_touches_worktree_set(&ev(
            "/repo/.git/worktrees/feat-a/index.lock"
        )));
        assert!(!event_touches_worktree_set(&ev("/repo/.git/ORIG_HEAD")));
    }

    #[test]
    fn discover_watch_dirs_missing_repo_is_empty() {
        let dir = tempdir().unwrap();
        assert!(discover_watch_dirs(dir.path()).is_empty());
    }

    #[test]
    fn event_touches_head_matches_head_paths() {
        let ev = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(PathBuf::from("/repo/.git/HEAD"));
        assert!(event_touches_head(&ev));
    }

    #[test]
    fn event_touches_head_ignores_index_writes() {
        let ev = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(PathBuf::from("/repo/.git/index"));
        assert!(!event_touches_head(&ev));
        assert!(event_touches_index(&ev));
    }

    #[test]
    fn remote_ref_writes_pulse_only_the_remote_kind() {
        let push = notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::File))
            .add_path(PathBuf::from("/repo/.git/refs/remotes/origin/feat/x"));
        assert!(event_touches_remote_ref(&push));
        assert!(!event_touches_head(&push));
        assert!(!event_touches_index(&push));

        let fetch = notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Data(
            notify::event::DataChange::Any,
        )))
        .add_path(PathBuf::from("/repo/.git/packed-refs"));
        assert!(event_touches_remote_ref(&fetch));

        // A local branch ref is not a push.
        let local = notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::File))
            .add_path(PathBuf::from("/repo/.git/refs/heads/feat"));
        assert!(!event_touches_remote_ref(&local));
    }

    /// Everything the `refs/remotes/` watch (or its `refs/` fallback) can
    /// report: only `origin` is a push, and a remote branch named like a git
    /// file never passes for HEAD, index, or a worktree change.
    #[test]
    fn remote_refs_tree_is_classified_by_remote_not_file_name() {
        let ev = |path: &str| {
            notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::Any))
                .add_path(PathBuf::from(path))
        };
        let only_remote = |path: &str| {
            let e = ev(path);
            event_touches_remote_ref(&e)
                && !event_touches_head(&e)
                && !event_touches_index(&e)
                && !event_touches_worktree_set(&e)
        };
        let nothing = |path: &str| {
            let e = ev(path);
            !event_touches_remote_ref(&e)
                && !event_touches_head(&e)
                && !event_touches_index(&e)
                && !event_touches_worktree_set(&e)
        };
        // The first fetch/push creates these, seen from the fallback watch.
        assert!(only_remote("/repo/.git/refs/remotes"));
        assert!(only_remote("/repo/.git/refs/remotes/origin"));
        assert!(only_remote("/repo/.git/refs/remotes/origin/HEAD"));
        assert!(only_remote("/repo/.git/refs/remotes/origin/index"));
        assert!(only_remote("/repo/.git/refs/remotes/origin/worktrees"));
        // Other remotes, and a remote whose name merely starts with "origin".
        assert!(nothing("/repo/.git/refs/remotes/upstream/HEAD"));
        assert!(nothing("/repo/.git/refs/remotes/upstream/index"));
        assert!(nothing("/repo/.git/refs/remotes/upstream/worktrees"));
        assert!(nothing("/repo/.git/refs/remotes/origin-fork/main"));
        // The rest of `refs/`'s direct children, seen from the fallback watch.
        assert!(nothing("/repo/.git/refs/heads"));
        assert!(nothing("/repo/.git/refs/tags"));
        assert!(nothing("/repo/.git/refs/stash"));
    }

    /// `refs/remotes/` is the one recursive watch: `feat/x` nests a dir deep,
    /// and a non-recursive FSEvents watch drops events below the watched
    /// dir's direct children. `refs/` itself is not watched then.
    #[test]
    fn discover_watch_dirs_watches_remote_refs_recursively() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let git = root.join(".git");
        std::fs::create_dir_all(git.join("refs/remotes/origin")).unwrap();
        std::fs::create_dir_all(git.join("refs/heads")).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();

        let dirs = discover_watch_dirs(root);
        assert_eq!(dirs.len(), 2);
        assert_eq!(
            dirs.get(&git.join("refs/remotes")),
            Some(&RecursiveMode::Recursive)
        );
        assert_eq!(dirs.get(&git), Some(&RecursiveMode::NonRecursive));
    }

    /// Never fetched: no `refs/remotes/`, so `refs/` is watched — shallowly —
    /// to see it appear.
    #[test]
    fn discover_watch_dirs_falls_back_to_refs_without_remotes() {
        let dir = repo_with_head();
        let git = dir.path().join(".git");
        std::fs::create_dir_all(git.join("refs/heads")).unwrap();

        let dirs = discover_watch_dirs(dir.path());
        assert_eq!(dirs.len(), 2);
        assert_eq!(
            dirs.get(&git.join("refs")),
            Some(&RecursiveMode::NonRecursive)
        );
    }

    /// Rescans keep each dir in its discovered mode, a dir watched in the
    /// wrong mode is re-watched, and the `refs/` fallback gives way to
    /// `refs/remotes/` once that exists.
    #[test]
    fn rescan_watches_each_dir_in_its_mode() {
        let dir = repo_with_head();
        let git = dir.path().join(".git");
        let refs = git.join("refs");
        let remotes = refs.join("remotes");
        std::fs::create_dir_all(refs.join("heads")).unwrap();
        let inner = empty_inner(dir.path());

        rescan_inner(&inner, None);
        assert_eq!(
            inner.lock().unwrap().watched.get(&refs),
            Some(&RecursiveMode::NonRecursive)
        );

        std::fs::create_dir_all(&remotes).unwrap();
        {
            let mut g = inner.lock().unwrap();
            assert!(watch_dir(
                &mut g.watcher,
                &remotes,
                RecursiveMode::NonRecursive
            ));
            g.watched
                .insert(remotes.clone(), RecursiveMode::NonRecursive);
        }

        rescan_inner(&inner, None);

        let watched = inner.lock().unwrap().watched.clone();
        assert_eq!(watched, discover_watch_dirs(dir.path()));
        assert_eq!(watched.get(&remotes), Some(&RecursiveMode::Recursive));
        assert!(!watched.contains_key(&refs));
    }

    /// A live watcher over `root`, through the same path `start` uses.
    fn live_watcher(
        root: &Path,
    ) -> (
        RecommendedWatcher,
        WatchSet,
        mpsc::UnboundedReceiver<PulseKind>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (watcher, watched) = build_watcher(
            "alpha".into(),
            root,
            tx,
            Arc::new(Mutex::new(ErrorRateMap::default())),
            Arc::new(Mutex::new(HealthState::default())),
        )
        .unwrap();
        (watcher, watched, rx)
    }

    /// Let the stream settle, then forget anything it reported so far, so only
    /// a write after this can satisfy the next assertion.
    async fn settle(rx: &mut mpsc::UnboundedReceiver<PulseKind>) {
        tokio::time::sleep(Duration::from_millis(500)).await;
        while rx.try_recv().is_ok() {}
    }

    /// Wait (bounded) for a `Remote` pulse; `false` when none arrives.
    async fn remote_pulse(rx: &mut mpsc::UnboundedReceiver<PulseKind>) -> bool {
        let pulsed = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(kind) = rx.recv().await {
                if kind == PulseKind::Remote {
                    return true;
                }
            }
            false
        })
        .await;
        matches!(pulsed, Ok(true))
    }

    /// End to end through the real FSEvents stream: a push of a branch with a
    /// slash writes a ref two levels below the origin dir, and that must reach
    /// the debounce task as a `Remote` pulse.
    #[tokio::test]
    async fn push_of_a_slashed_branch_pulses_remote() {
        let dir = repo_with_head();
        let remotes = dir.path().join(".git/refs/remotes");
        std::fs::create_dir_all(remotes.join("origin/feat")).unwrap();
        let (_watcher, watched, mut rx) = live_watcher(dir.path());
        assert_eq!(watched.get(&remotes), Some(&RecursiveMode::Recursive));

        settle(&mut rx).await;
        std::fs::write(remotes.join("origin/feat/x"), "0123456789abcdef\n").unwrap();
        assert!(remote_pulse(&mut rx).await, "push of origin/feat/x");
    }

    /// A repo that has never fetched has no `refs/remotes/`. The first push —
    /// of a slashed branch, so the whole `remotes/origin/feat/` chain appears
    /// at once — must still pulse, and after the rescan the debounce task runs
    /// on every `Remote` burst, later pushes must pulse too.
    #[tokio::test]
    async fn first_push_without_remote_refs_dir_pulses_and_so_do_later_ones() {
        let dir = repo_with_head();
        let refs = dir.path().join(".git/refs");
        std::fs::create_dir_all(refs.join("heads")).unwrap();
        std::fs::create_dir_all(refs.join("tags")).unwrap();
        let remotes = refs.join("remotes");
        let (watcher, watched, mut rx) = live_watcher(dir.path());
        assert!(!watched.contains_key(&remotes));
        let inner = Mutex::new(Inner {
            watcher,
            watched,
            root: dir.path().to_path_buf(),
        });

        settle(&mut rx).await;
        std::fs::create_dir_all(remotes.join("origin/feat")).unwrap();
        std::fs::write(remotes.join("origin/feat/x"), "0123456789abcdef\n").unwrap();
        assert!(
            remote_pulse(&mut rx).await,
            "first push, creating refs/remotes"
        );

        // What the debounce task does after a burst with a `Remote` pulse.
        rescan_inner(&inner, None);
        assert_eq!(
            inner.lock().unwrap().watched.get(&remotes),
            Some(&RecursiveMode::Recursive)
        );

        settle(&mut rx).await;
        std::fs::write(remotes.join("origin/feat/y"), "0123456789abcdef\n").unwrap();
        assert!(remote_pulse(&mut rx).await, "later push of origin/feat/y");
    }

    #[test]
    fn event_touches_index_ignores_lock_file() {
        let ev = notify::Event::new(notify::EventKind::Create(notify::event::CreateKind::File))
            .add_path(PathBuf::from("/repo/.git/index.lock"));
        assert!(!event_touches_index(&ev));
        assert!(!event_touches_head(&ev));
    }

    /// Project switch: the old project's watcher is *dropped* (its stream
    /// stops), the new one is reported as needing a start, and re-activating
    /// the same project doesn't churn a restart.
    #[test]
    fn retain_only_swaps_the_active_project() {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let mut map = HashMap::new();
        map.insert("alpha".to_string(), DropFlag(dropped.clone()));

        assert!(retain_only(&mut map, Some("beta")));
        assert!(dropped.load(Ordering::Relaxed), "alpha's watcher must stop");
        assert!(map.is_empty());

        let mut live: HashMap<String, u8> = HashMap::from([("beta".to_string(), 1)]);
        assert!(!retain_only(&mut live, Some("beta")));
        assert_eq!(live.len(), 1);

        assert!(!retain_only(&mut live, None));
        assert!(live.is_empty());
    }

    /// Health state that has been erroring long enough to justify a rebuild.
    /// `None` on a machine booted seconds ago (monotonic clock can't go back
    /// that far) — the supervisor tests then skip rather than hang.
    fn erroring_health() -> Option<Arc<Mutex<HealthState>>> {
        let long_ago = Instant::now().checked_sub(Duration::from_secs(120))?;
        let mut h = HealthState::default();
        for _ in 0..5 {
            h.record_err(long_ago);
        }
        Some(Arc::new(Mutex::new(h)))
    }

    fn empty_inner(root: &Path) -> Arc<Mutex<Inner>> {
        let watcher = notify::recommended_watcher(|_res| {}).unwrap();
        Arc::new(Mutex::new(Inner {
            watcher,
            watched: WatchSet::new(),
            root: root.to_path_buf(),
        }))
    }

    fn repo_with_head() -> tempfile::TempDir {
        let dir = tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        dir
    }

    /// Control for the test below: a *live* watcher does get rebuilt, so an
    /// empty watch set there really is the stop flag's doing.
    #[tokio::test(start_paused = true)]
    async fn supervisor_rebuilds_a_live_watcher() {
        let Some(health) = erroring_health() else {
            return;
        };
        let dir = repo_with_head();
        let inner = empty_inner(dir.path());
        let (tx, _rx) = mpsc::unbounded_channel();
        let stopped = Arc::new(AtomicBool::new(false));
        tokio::spawn(supervise_watcher(
            "alpha".into(),
            inner.clone(),
            tx,
            Arc::new(Mutex::new(ErrorRateMap::default())),
            health,
            stopped,
        ));
        tokio::time::sleep(SUPERVISOR_TICK * 3).await;
        assert!(!inner.lock().unwrap().watched.is_empty());
    }

    /// A stopped watcher's supervisor exits instead of resurrecting it.
    #[tokio::test(start_paused = true)]
    async fn supervisor_does_not_rebuild_after_stop() {
        let Some(health) = erroring_health() else {
            return;
        };
        let dir = repo_with_head();
        let inner = empty_inner(dir.path());
        let (tx, _rx) = mpsc::unbounded_channel();
        let stopped = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(supervise_watcher(
            "alpha".into(),
            inner.clone(),
            tx,
            Arc::new(Mutex::new(ErrorRateMap::default())),
            health,
            stopped,
        ));
        tokio::time::timeout(SUPERVISOR_TICK * 3, task)
            .await
            .expect("supervisor should exit once stopped")
            .unwrap();
        assert!(inner.lock().unwrap().watched.is_empty());
    }

    #[test]
    fn resolve_git_dir_follows_file_pointer() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("wt");
        let real = dir.path().join("real-gitdir");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(root.join(".git"), format!("gitdir: {}\n", real.display())).unwrap();
        assert_eq!(resolve_git_dir(&root), real);
    }
}
