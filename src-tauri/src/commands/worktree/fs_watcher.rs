//! Per-worktree working-tree file watcher.
//!
//! The `.git` watcher (`commands::git_watcher`) only sees commits, stages, and
//! checkouts — HEAD and `index` touches. A *pure working-tree edit* (an agent
//! writing code without `git add`) touches no `.git` file, so before this it
//! was invisible to the status service until the slow 15 s fallback poll. This
//! watches the worktree root directly and feeds two consumers from one
//! recursive FSEvents stream:
//!
//! * **Status pulse** (`RefreshCause::FsEdit`) — so the sidebar diffstat
//!   updates within a few hundred ms on a fast repo while the window is
//!   focused.
//! * **File browser** (`worktree-fs-changed`) — so an open file browser
//!   re-lists the directories that changed.
//!
//! **Cost control is the whole game.** `target/` (10-30 GB, see AGENTS.md) and
//! `node_modules/` churn constantly during builds, and every event lands on
//! notify's callback thread.
//!
//! For the status pulse an event is dropped unless it could change
//! `git status`: not under `.git`, not under a top-level churner
//! ([`SKIP_TOP_LEVEL`]), not inside another worktree nested in this one (raum
//! keeps linked worktrees under `<root>/.raum/`, so the main worktree's stream
//! sees every edit made in any of them), and not ignored by the root
//! `.gitignore`, `info/exclude` or the user's global excludes file. A burst of
//! real edits is coalesced by a 150 ms debounce before the single pulse (the
//! status service then paces its recomputes — at least 200 ms apart, up to 2 s
//! on a slow repo, 5 s while the window is unfocused — and only emits when the
//! computed status actually changed).
//!
//! For the file browser nothing is forwarded unless a browser asked for it:
//! the frontend names the directories it has loaded
//! (`worktree_fs_browse`, see [`BrowseDirs`]) and only a change directly
//! inside one of those is sent. With no browser open the stream costs one
//! atomic load per event; a build in a collapsed `target/` costs a hash lookup
//! per event and emits nothing. gitignore is NOT applied here — the browser
//! lists everything on disk, Finder-style. A burst that overflows the payload
//! cap degrades to "refetch everything you have loaded" and then holds the
//! next emit back for [`OVERFLOW_HOLD`], so a storm in an *expanded* build
//! directory re-lists about once a second instead of seven times.
//!
//! **fd cost:** notify's FSEvents backend watches each worktree with one
//! *recursive* stream (~1 fd), inherently cheap — ignored-subtree events are
//! dropped by the filters in the callback, never registered as separate
//! watches.
//!
//! Watcher lifecycle is tied to the status service's subscription set, which
//! only ever holds the *active project's* visible worktrees — never inactive
//! projects. Construction is done off the status-service lock (see
//! `status_service::set_subscriptions`).
//!
//! Errors self-heal like `git_watcher`: notify-backend errors are rate-limited
//! in the log and a supervisor rebuilds the watcher after they persist.
//!
//! The ignore rules are read at start and re-read when the root `.gitignore`
//! changes; the nested-worktree list is re-read whenever the status service's
//! subscription set gains a path (a worktree was created). Nested `.gitignore`
//! files are not read — an ignored tree they describe still pulses, which
//! costs a paced recompute that finds nothing.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tauri::Emitter;
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::status_service::RefreshCause;
use crate::commands::notify_watch::{
    ErrorRateMap, HealthState, SUPERVISOR_TICK, emit_rate_limited_error,
};

/// Coalesce a burst of edits (an agent saving many files at once) into one
/// pulse. The status service paces its recomputes on top.
const DEBOUNCE: Duration = Duration::from_millis(150);

/// Max distinct directories carried in one `worktree-fs-changed` payload. Past
/// this cap the payload degrades to `dirs: null` ("refetch everything you have
/// loaded") instead of an unbounded list.
const BROWSER_DIR_CAP: usize = 64;

/// How long the browser stream collects after an overflowed emit before the
/// next one. An overflow means a storm inside loaded directories, and every
/// emit re-lists all of them.
const OVERFLOW_HOLD: Duration = Duration::from_secs(1);

/// Payload of the `worktree-fs-changed` event — the file browser's refresh
/// signal.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FsChangedPayload {
    /// The worktree path exactly as subscribed (what the frontend knows).
    path: String,
    /// Root-relative dirs whose listings changed; `None` = refetch all loaded.
    dirs: Option<Vec<String>>,
}

/// The directories of one worktree a file browser currently has loaded,
/// root-relative (`""` is the root). Owned by the status service, set by the
/// `worktree_fs_browse` command and read by the watcher callback: only a
/// change directly inside one of them reaches the webview. Empty = no browser.
#[derive(Debug, Default)]
pub(super) struct BrowseDirs {
    /// Mirrors `!dirs.is_empty()`, so the callback skips the lock entirely
    /// while no browser is open.
    on: AtomicBool,
    dirs: RwLock<HashSet<PathBuf>>,
}

impl BrowseDirs {
    /// Replace the loaded set.
    pub(super) fn set(&self, dirs: impl IntoIterator<Item = String>) {
        let next: HashSet<PathBuf> = dirs.into_iter().map(PathBuf::from).collect();
        let Ok(mut guard) = self.dirs.write() else {
            return;
        };
        self.on.store(!next.is_empty(), Ordering::Relaxed);
        *guard = next;
    }

    pub(super) fn is_empty(&self) -> bool {
        !self.on.load(Ordering::Relaxed)
    }

    /// True when a browser has `rel_dir` loaded.
    fn wants(&self, rel_dir: &Path) -> bool {
        self.on.load(Ordering::Relaxed) && self.dirs.read().is_ok_and(|dirs| dirs.contains(rel_dir))
    }
}

/// What decides whether a path can change `git status`.
struct StatusFilter {
    /// Root `.gitignore` + the repository's `info/exclude`.
    gitignore: Gitignore,
    /// The user's global excludes file (`core.excludesFile`).
    global: Gitignore,
    /// Root-relative paths of other worktrees that live inside this one.
    nested: Vec<PathBuf>,
}

impl StatusFilter {
    fn load(root: &Path) -> Self {
        let common = git_common_dir(root);
        Self {
            gitignore: build_gitignore(root, common.as_deref()),
            global: Gitignore::global().0,
            nested: nested_worktrees(root, common.as_deref()),
        }
    }

    /// True when a change at `rel` (root-relative) should trigger a status
    /// recompute. Cheapest tests first: the build churn is rejected on one
    /// `OsStr` compare before any matcher walks its ancestors.
    fn is_relevant(&self, rel: &Path) -> bool {
        if under_skipped_top_level(rel) {
            return false;
        }
        if self.nested.iter().any(|nested| rel.starts_with(nested)) {
            return false;
        }
        // Both matchers take the relative path: the global one is rooted at
        // the process cwd and rejects an absolute path outside it.
        !self
            .gitignore
            .matched_path_or_any_parents(rel, false)
            .is_ignore()
            && !self
                .global
                .matched_path_or_any_parents(rel, false)
                .is_ignore()
    }
}

/// Re-reads a watcher's [`StatusFilter`] from disk. Handed to the status
/// service, which calls it when a worktree may have been added.
#[derive(Clone)]
pub(super) struct FilterHandle {
    root: PathBuf,
    filter: Arc<RwLock<StatusFilter>>,
}

impl FilterHandle {
    pub(super) fn refresh(&self) {
        let fresh = StatusFilter::load(&self.root);
        if let Ok(mut filter) = self.filter.write() {
            *filter = fresh;
        }
    }
}

/// Holds the live watcher and the root it watches so the supervisor can swap
/// the watcher out on rebuild without disturbing anything else.
struct Inner {
    watcher: RecommendedWatcher,
    root: PathBuf,
}

/// Cloneable handles the watcher callback + supervisor rebuild both need, bundled
/// so `build_watcher` / `supervise_watcher` don't carry them positionally.
#[derive(Clone)]
struct WatcherDeps {
    /// One `()` per relevant event → the debounce task → a `FsEdit` trigger.
    raw_tx: mpsc::UnboundedSender<()>,
    /// Root-relative dir of every change a browser has loaded → the browser
    /// debounce → a `worktree-fs-changed` emit.
    browser_tx: mpsc::UnboundedSender<PathBuf>,
    browse: Arc<BrowseDirs>,
    filter: FilterHandle,
    error_state: Arc<Mutex<ErrorRateMap>>,
    health: Arc<Mutex<HealthState>>,
}

/// A running working-tree watcher. Dropping it aborts its tasks and releases
/// the underlying notify watcher (stops watching).
pub(super) struct WorktreeFsWatcher {
    supervisor: tauri::async_runtime::JoinHandle<()>,
    debounce: tauri::async_runtime::JoinHandle<()>,
    /// Debounces the browser stream into `worktree-fs-changed` emits.
    browser_debounce: tauri::async_runtime::JoinHandle<()>,
    filter: FilterHandle,
    /// Owns the live notify watcher (the supervisor holds a clone for rebuilds).
    /// Held only to keep the watcher alive for this struct's lifetime — never
    /// read directly, so it carries the conventional leading underscore.
    _inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for WorktreeFsWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeFsWatcher").finish_non_exhaustive()
    }
}

impl Drop for WorktreeFsWatcher {
    fn drop(&mut self) {
        self.supervisor.abort();
        self.debounce.abort();
        self.browser_debounce.abort();
    }
}

impl WorktreeFsWatcher {
    /// Start watching `root` (a worktree path). Forwards a `RefreshCause::FsEdit`
    /// into `trigger_tx` (the status service's per-path trigger channel) on each
    /// debounced burst of non-ignored file activity, and emits
    /// `worktree-fs-changed` for changes inside the directories `browse` names.
    /// Returns `Err` only when the OS refuses to create the watcher at all —
    /// the caller degrades to the status service's fallback poll.
    pub(super) fn start(
        root: PathBuf,
        trigger_tx: mpsc::UnboundedSender<RefreshCause>,
        app: tauri::AppHandle,
        browse: Arc<BrowseDirs>,
    ) -> notify::Result<Self> {
        // The frontend keys worktrees by the path it subscribed with — carry
        // that verbatim in the event payload, before canonicalization below.
        let payload_path = root.to_string_lossy().to_string();
        // Canonicalize once up front. notify's FSEvents backend reports
        // canonical event paths, so a non-canonical root (e.g. a worktree under
        // a symlinked dir like macOS `/tmp` -> `/private/tmp`) would make every
        // `strip_prefix(root)` in the callback fail and drop every event.
        // Fall back to the raw path if the dir can't be resolved (it always
        // should — it's a live worktree).
        let root = std::fs::canonicalize(&root).unwrap_or(root);

        let (raw_tx, mut raw_rx) = mpsc::unbounded_channel::<()>();
        let (browser_tx, browser_rx) = mpsc::unbounded_channel::<PathBuf>();
        let filter = FilterHandle {
            filter: Arc::new(RwLock::new(StatusFilter::load(&root))),
            root: root.clone(),
        };
        let deps = WatcherDeps {
            raw_tx,
            browser_tx,
            browse,
            filter: filter.clone(),
            error_state: Arc::new(Mutex::new(ErrorRateMap::default())),
            health: Arc::new(Mutex::new(HealthState::default())),
        };

        // `deps` is cloned into the supervisor (for rebuilds) and the callback;
        // the debounce task owns the sole `raw_rx`.
        let watcher = build_watcher(root.clone(), &deps)?;
        let inner = Arc::new(Mutex::new(Inner { watcher, root }));

        let debounce = tauri::async_runtime::spawn(async move {
            while raw_rx.recv().await.is_some() {
                let deadline = tokio::time::Instant::now() + DEBOUNCE;
                loop {
                    tokio::select! {
                        maybe = raw_rx.recv() => {
                            if maybe.is_none() {
                                return;
                            }
                        }
                        () = tokio::time::sleep_until(deadline) => break,
                    }
                }
                // The receiver is gone only once the path is unsubscribed; stop.
                if trigger_tx.send(RefreshCause::FsEdit).is_err() {
                    return;
                }
            }
        });

        let browser_debounce = tauri::async_runtime::spawn(async move {
            let mut browser_rx = browser_rx;
            let mut hold = DEBOUNCE;
            while let Some(dirs) = next_browser_burst(&mut browser_rx, hold).await {
                hold = if dirs.is_none() {
                    OVERFLOW_HOLD
                } else {
                    DEBOUNCE
                };
                let payload = FsChangedPayload {
                    path: payload_path.clone(),
                    dirs,
                };
                let _ = app.emit("worktree-fs-changed", &payload);
            }
        });

        let supervisor = tauri::async_runtime::spawn(supervise_watcher(inner.clone(), deps));

        Ok(Self {
            supervisor,
            debounce,
            browser_debounce,
            filter,
            _inner: inner,
        })
    }

    /// Handle for re-reading this watcher's ignore rules and nested worktrees.
    pub(super) fn filter_handle(&self) -> FilterHandle {
        self.filter.clone()
    }
}

/// Collect one burst of the browser stream: wait for a first changed dir, keep
/// collecting for `hold`, and return the root-relative dirs — or `Some(None)`
/// once more than [`BROWSER_DIR_CAP`] distinct ones changed ("refetch all
/// loaded"). `None` when the stream closed.
async fn next_browser_burst(
    rx: &mut mpsc::UnboundedReceiver<PathBuf>,
    hold: Duration,
) -> Option<Option<Vec<String>>> {
    let first = rx.recv().await?;
    let mut dirs: HashSet<PathBuf> = HashSet::from([first]);
    let deadline = tokio::time::Instant::now() + hold;
    loop {
        tokio::select! {
            maybe = rx.recv() => {
                let dir = maybe?;
                if dirs.len() <= BROWSER_DIR_CAP {
                    dirs.insert(dir);
                }
            }
            () = tokio::time::sleep_until(deadline) => break,
        }
    }
    Some((dirs.len() <= BROWSER_DIR_CAP).then(|| {
        dirs.iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect()
    }))
}

/// Build a `RecommendedWatcher` rooted at `root`. The callback sorts every
/// event path into the two streams (see the module docs), records health for
/// the supervisor, and routes errors through the rate-limited reporter. Used
/// by both initial start and the supervisor rebuild so the two paths can't
/// drift.
fn build_watcher(root: PathBuf, deps: &WatcherDeps) -> notify::Result<RecommendedWatcher> {
    let cb_root = root.clone();
    let deps = deps.clone();

    let mut watcher =
        notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(ev) => {
                if let Ok(mut h) = deps.health.lock() {
                    h.record_ok();
                }
                if !matches!(
                    ev.kind,
                    EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_)
                ) {
                    return;
                }
                let mut pulse = false;
                let mut rules_changed = false;
                for path in &ev.paths {
                    let Ok(rel) = path.strip_prefix(&cb_root) else {
                        continue;
                    };
                    if under_git_dir(rel) {
                        continue;
                    }
                    if let Some(parent) = rel.parent()
                        && deps.browse.wants(parent)
                    {
                        let _ = deps.browser_tx.send(parent.to_path_buf());
                    }
                    rules_changed |= rel == Path::new(".gitignore");
                    pulse = pulse
                        || deps
                            .filter
                            .filter
                            .read()
                            .is_ok_and(|filter| filter.is_relevant(rel));
                }
                // Rare, and two small file reads: fine on the callback thread.
                if rules_changed {
                    deps.filter.refresh();
                }
                if pulse {
                    let _ = deps.raw_tx.send(());
                }
            }
            Err(e) => {
                if let Ok(mut h) = deps.health.lock() {
                    h.record_err(Instant::now());
                }
                emit_rate_limited_error(
                    &deps.error_state,
                    "worktree_fs_watcher",
                    cb_root.display(),
                    &e,
                );
            }
        })?;

    // One recursive FSEvents stream; everything else is dropped in the callback.
    watcher.watch(&root, RecursiveMode::Recursive)?;
    Ok(watcher)
}

/// The repository's shared git directory for the worktree at `root`: `.git`
/// itself for the main worktree; for a linked one, what its git dir's
/// `commondir` file points at. `None` when `root` is not a worktree.
fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let raw = std::fs::read_to_string(&dot_git).ok()?;
    let pointer = raw.strip_prefix("gitdir:")?.trim();
    let git_dir = root.join(pointer);
    let common = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
    std::fs::canonicalize(git_dir.join(common.trim())).ok()
}

/// Root-relative paths of the repository's other worktrees that live inside
/// `root`. Read from the shared git dir's `worktrees/*/gitdir` files (each
/// names a linked worktree's `.git` file) — no subprocess. The main worktree
/// is a candidate too: a linked worktree can contain it only in odd layouts,
/// but the check is free.
fn nested_worktrees(root: &Path, common: Option<&Path>) -> Vec<PathBuf> {
    let Some(common) = common else {
        return Vec::new();
    };
    let mut candidates: Vec<PathBuf> = common.parent().map(Path::to_path_buf).into_iter().collect();
    if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
        for entry in entries.flatten() {
            if let Ok(raw) = std::fs::read_to_string(entry.path().join("gitdir"))
                && let Some(worktree) = Path::new(raw.trim()).parent()
            {
                candidates.push(worktree.to_path_buf());
            }
        }
    }
    candidates
        .into_iter()
        .filter_map(|worktree| {
            let worktree = std::fs::canonicalize(&worktree).ok()?;
            let rel = worktree.strip_prefix(root).ok()?;
            (!rel.as_os_str().is_empty()).then(|| rel.to_path_buf())
        })
        .collect()
}

/// Build a gitignore matcher from the worktree's root `.gitignore` and the
/// repository's `info/exclude` (in the shared git dir, so a linked worktree
/// reads the same one git does). Missing files are skipped; on a build error
/// we fall back to an empty matcher (no filtering) rather than failing the
/// watcher.
// ponytail: root .gitignore only; nested-ignored trees still pulse (harmless —
// the recompute just finds nothing). Feeding every nested `.gitignore` in would
// cost a full `ignore::WalkBuilder` pass at watcher start, which the watcher
// currently avoids entirely; add it if a nested-ignored tree ever churns hard
// enough to matter.
fn build_gitignore(root: &Path, common: Option<&Path>) -> Gitignore {
    let mut builder = GitignoreBuilder::new(root);
    // `add` returns `Some(err)` on failure; a missing file is a benign skip.
    let _ = builder.add(root.join(".gitignore"));
    if let Some(common) = common {
        let _ = builder.add(common.join("info").join("exclude"));
    }
    builder.build().unwrap_or_else(|e| {
        warn!(id = %root.display(), error = %e, "worktree_fs_watcher: gitignore build failed");
        Gitignore::empty()
    })
}

/// Top-level directory names under the worktree root whose whole subtree is
/// dropped from the status pulse on a single `OsStr` compare, before the
/// gitignore matcher runs.
///
/// `.git` is git's own state (a linked worktree's `.git` is a pointer file —
/// same first component). The rest are the churners a `cargo build` /
/// `bun install` fires thousands of events per second for, straight onto
/// notify's callback thread; `matched_path_or_any_parents` re-walks every
/// ancestor of every one of them, and would reject them anyway.
///
// ponytail: a repo that *tracks* a top-level `target`/`dist`/`node_modules`
// loses prompt status on edits there — the 15 s fallback poll still catches
// them. Make it gitignore-derived if that ever bites.
const SKIP_TOP_LEVEL: [&str; 4] = [".git", "target", "node_modules", "dist"];

/// True when the root-relative `rel` is `.git` itself or lives under it — the
/// one thing neither stream carries.
fn under_git_dir(rel: &Path) -> bool {
    rel.components()
        .next()
        .is_some_and(|c| c.as_os_str() == ".git")
}

/// True when the first component of the root-relative `rel` is one of
/// [`SKIP_TOP_LEVEL`].
fn under_skipped_top_level(rel: &Path) -> bool {
    rel.components()
        .next()
        .is_some_and(|c| SKIP_TOP_LEVEL.iter().any(|skip| c.as_os_str() == *skip))
}

/// Rebuild the watcher once notify has been erroring long enough (see
/// [`HealthState::rebuild_due`]). Backs off exponentially when the rebuild
/// itself fails (typically also EMFILE). The rebuilt watcher gets fresh clones
/// of `raw_tx`/`browser_tx` into the same channels (via `deps`), so the debounce
/// tasks — which hold the receivers — keep working.
async fn supervise_watcher(inner: Arc<Mutex<Inner>>, deps: WatcherDeps) {
    let health = deps.health.clone();
    let mut tick = tokio::time::interval(SUPERVISOR_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tick.tick().await; // interval fires immediately once; skip it.
    loop {
        tick.tick().await;

        let now = Instant::now();
        {
            let Ok(h) = health.lock() else { continue };
            if h.rebuild_due(now).is_none() {
                continue;
            }
        }

        // Snapshot the root outside the lock so notify's stream construction
        // doesn't run while `inner` is held.
        let root = match inner.lock() {
            Ok(g) => g.root.clone(),
            Err(_) => continue,
        };
        match build_watcher(root.clone(), &deps) {
            Ok(new_watcher) => {
                if let Ok(mut g) = inner.lock() {
                    g.watcher = new_watcher;
                }
                if let Ok(mut h) = health.lock() {
                    h.mark_rebuilt();
                }
                info!(id = %root.display(), "worktree_fs_watcher: rebuilt watcher after sustained errors");
            }
            Err(e) => {
                if let Ok(mut h) = health.lock() {
                    let (attempt, backoff) = h.defer_rebuild(now);
                    warn!(
                        id = %root.display(),
                        error = %e,
                        attempt = attempt,
                        retry_in_secs = backoff.as_secs(),
                        "worktree_fs_watcher: rebuild failed, backing off",
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A filter built in-memory (no filesystem) from gitignore rules, global
    /// excludes and nested worktree paths.
    fn filter(rules: &[&str], global: &[&str], nested: &[&str]) -> StatusFilter {
        let build = |rules: &[&str]| {
            let mut builder = GitignoreBuilder::new("/repo");
            for rule in rules {
                builder.add_line(None, rule).expect("valid gitignore rule");
            }
            builder.build().expect("gitignore builds")
        };
        StatusFilter {
            gitignore: build(rules),
            global: build(global),
            nested: nested.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    fn under_skipped_top_level_matches_git_and_churners() {
        // `.git` — a directory in the main worktree, a pointer file in a
        // linked one; same first component either way.
        assert!(under_skipped_top_level(Path::new(".git")));
        assert!(under_skipped_top_level(Path::new(".git/objects/ab/cd")));
        // The gitignore-matcher bypass: build churn rejected on one compare.
        assert!(under_skipped_top_level(Path::new("target/debug/deps/x.o")));
        assert!(under_skipped_top_level(Path::new("node_modules/a/b.js")));
        assert!(under_skipped_top_level(Path::new("dist/app.js")));
        // Lookalikes are NOT skipped.
        assert!(!under_skipped_top_level(Path::new(
            ".github/workflows/ci.yml"
        )));
        assert!(!under_skipped_top_level(Path::new("src/.gitkeep")));
        assert!(!under_skipped_top_level(Path::new("src/main.rs")));
        // Nested, not top-level — the gitignore matcher still owns these.
        assert!(!under_skipped_top_level(Path::new("crates/core/target/x")));
    }

    #[test]
    fn under_git_dir_only_excludes_git() {
        assert!(under_git_dir(Path::new(".git")));
        assert!(under_git_dir(Path::new(".git/index")));
        assert!(!under_git_dir(Path::new("target/debug/x.o")));
        assert!(!under_git_dir(Path::new(".github/ci.yml")));
    }

    #[test]
    fn status_filter_drops_what_cannot_change_git_status() {
        let f = filter(
            &["target/", "node_modules/", "*.log"],
            &[".DS_Store"],
            &[".raum/feat-a"],
        );

        assert!(!f.is_relevant(Path::new(".git/index")));
        // gitignored build churn (parent-walk catches the dir rule).
        assert!(!f.is_relevant(Path::new("crates/core/target/debug/foo.rlib")));
        assert!(!f.is_relevant(Path::new("web/node_modules/x/index.js")));
        assert!(!f.is_relevant(Path::new("run.log")));
        // The user's global excludes.
        assert!(!f.is_relevant(Path::new("src/.DS_Store")));
        // An edit inside another worktree that lives in this one.
        assert!(!f.is_relevant(Path::new(".raum/feat-a/src/main.rs")));

        // Kept: real source edits — these must still pulse.
        assert!(f.is_relevant(Path::new("src/main.rs")));
        assert!(f.is_relevant(Path::new("Cargo.toml")));
        assert!(f.is_relevant(Path::new("crates/core/lib.rs")));
        // A sibling of the nested worktree is not inside it.
        assert!(f.is_relevant(Path::new(".raum/feat-ab/notes.md")));
    }

    #[test]
    fn browse_dirs_pass_only_loaded_directories() {
        let browse = BrowseDirs::default();
        assert!(browse.is_empty());
        assert!(!browse.wants(Path::new("")));

        browse.set([String::new(), "src".to_string()]);
        assert!(browse.wants(Path::new("")));
        assert!(browse.wants(Path::new("src")));
        // Collapsed, never loaded: a build there reaches nobody.
        assert!(!browse.wants(Path::new("target/debug/deps")));
        assert!(!browse.wants(Path::new("src/lib")));

        browse.set([]);
        assert!(browse.is_empty());
        assert!(!browse.wants(Path::new("src")));
    }

    /// Main worktree with one linked worktree inside it and one beside it.
    #[test]
    fn nested_worktrees_finds_only_the_ones_inside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap().join("repo");
        let inside = root.join(".raum/feat-a");
        let beside = root.parent().unwrap().join("repo-feat-b");
        for (id, worktree) in [("feat-a", &inside), ("feat-b", &beside)] {
            let git_dir = root.join(".git/worktrees").join(id);
            std::fs::create_dir_all(&git_dir).unwrap();
            std::fs::create_dir_all(worktree).unwrap();
            std::fs::write(
                git_dir.join("gitdir"),
                format!("{}\n", worktree.join(".git").display()),
            )
            .unwrap();
            std::fs::write(git_dir.join("commondir"), "../..\n").unwrap();
            std::fs::write(
                worktree.join(".git"),
                format!("gitdir: {}\n", git_dir.display()),
            )
            .unwrap();
        }

        let common = git_common_dir(&root).unwrap();
        assert_eq!(common, root.join(".git"));
        assert_eq!(
            nested_worktrees(&root, Some(&common)),
            vec![PathBuf::from(".raum/feat-a")]
        );
        // The linked worktree resolves to the same shared git dir, and holds
        // no other worktree.
        let linked_common = git_common_dir(&inside).unwrap();
        assert_eq!(linked_common, root.join(".git"));
        assert!(nested_worktrees(&inside, Some(&linked_common)).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn browser_burst_lists_dirs_and_degrades_past_the_cap() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send(PathBuf::from("src")).unwrap();
        tx.send(PathBuf::from("src")).unwrap();
        tx.send(PathBuf::new()).unwrap();
        let mut dirs = next_browser_burst(&mut rx, DEBOUNCE)
            .await
            .unwrap()
            .unwrap();
        dirs.sort();
        assert_eq!(dirs, vec![String::new(), "src".to_string()]);

        for i in 0..=BROWSER_DIR_CAP + 1 {
            tx.send(PathBuf::from(format!("d{i}"))).unwrap();
        }
        assert_eq!(next_browser_burst(&mut rx, OVERFLOW_HOLD).await, Some(None));

        drop(tx);
        assert_eq!(next_browser_burst(&mut rx, DEBOUNCE).await, None);
    }
}
