//! The native terminal grid inside raum's window (`native/PLAN.md`).
//!
//! The views come from `native/RaumTerm`, a Swift dynamic library loaded at
//! runtime. raum needs it: there is no other terminal. If it is missing or
//! does not load, [`native_grid_status`] says why (the frontend shows a
//! "reinstall raum" screen), the grid commands answer `unavailable:` and
//! nothing creates or attaches a session (`require_library`).
//!
//! One native view per window draws every pane's frame, header, tabs,
//! dividers and terminal body. The frontend sends the whole layout as a
//! snapshot ([`native_grid_apply`]) and gets the user's gestures back as
//! `native-grid:event`s.
//!
//! Data path for a session the snapshot draws natively (`nativeBody: true`):
//!   * output: the bridge's data callback hands each tmux chunk to [`feed`]
//!     — straight from the bridge thread into the native view (see the slot
//!     read in `commands/terminal/bridge.rs`);
//!   * input: the view reports the bytes the user typed (an `input` grid
//!     event), which go to the session's bridge in order and through the same
//!     keystroke handling as `terminal_send_keys` (`native_input.rs`);
//!   * size: the view owns the grid (its cell metrics are Ghostty's), so its
//!     `resize` events drive the tmux window.
//!
//! A snapshot that stops marking a session native (its tab closed, its pane
//! parked, the grid torn down) releases its route before the grid sees that
//! snapshot: its output is dropped until a snapshot routes it again, and the
//! recreated terminal is seeded from tmux.
//!
//! History (wave 5, `backend-history`). A native terminal only sees output
//! from the moment it is routed, so the backend gives it its past:
//!   * **seed** — when a routed terminal reports its first size, and whenever
//!     a new bridge is built for a routed session, the terminal is reset and
//!     fed tmux's history and screen, cut exactly against the live stream
//!     (see [`seed_blocking`] and `native_seed.rs`). A pane on the alternate
//!     screen (vim or less in a shell, a full-screen harness) gets its normal
//!     buffer under the program's frame, so leaving the program shows what
//!     it covered; its first size also nudges the program to repaint.
//!   * **size** — a bridge built for a routed session opens at the size its
//!     native terminal reported ([`bridge_size`]), not the caller's guess.
//!   * **snapshots** — the reboot snapshot of every session with a live
//!     bridge is captured from tmux (`native_snapshots.rs`), debounced on
//!     output, flushed on quit ([`flush_snapshots`]).
//!   * **replay** — a routed session with no live pane (the tmux server died
//!     and its recovery has not, or could not, bring it back) shows its
//!     stored snapshot.
//!
//! History on demand (contract 8, wave 6b). A terminal is seeded with the
//! newest 10 000 tmux rows. When the user scrolls to its top the library
//! sends `history-request`; if tmux has older rows than the terminal holds,
//! the terminal is seeded again 10 000 rows deeper (up to tmux's 100 000),
//! through the same job queue, hold and cut as every seed, between
//! `raum_grid_seed_begin` / `raum_grid_seed_end` so the view stays on the
//! same rows ([`seed::History`], [`deepen_blocking`]). The depth belongs to
//! the terminal's route: a recreated terminal starts at 10 000 again.
//!
//! macOS only.

#![allow(unsafe_code)]

#[path = "commands/terminal/native_input.rs"]
mod input;
#[path = "commands/terminal/native_seed.rs"]
mod seed;
#[path = "commands/terminal/native_snapshots.rs"]
mod snapshots;

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use raum_core::snapshot_store;
use raum_tmux::manager::SeedTarget;
use raum_tmux::{ControlBridgeHandle, TmuxManager};
use tauri::{AppHandle, Emitter, Listener, Manager, WebviewWindow};

use crate::state::AppHandleState;

use seed::{Gate, Job};
use snapshots::{Track, Written};

// Contract 2 (`native/PLAN.md`).
type GridEventCallback = extern "C" fn(*const c_char);
type GridCreateFn = unsafe extern "C" fn(*mut c_void, GridEventCallback);
type GridApplyFn = unsafe extern "C" fn(*const c_char);
type GridFeedFn = unsafe extern "C" fn(*const c_char, *const u8, isize);
type GridOverlaysFn = unsafe extern "C" fn(*const f64, isize, *const f64, isize);
type GridDestroyFn = unsafe extern "C" fn();
// Contract 7 (wave 6).
type GridSearchFn = unsafe extern "C" fn(*const c_char, *const c_char, c_int);
type GridPerformFn = unsafe extern "C" fn(*const c_char, *const c_char);
// Contract 8 (wave 6b). `rows`: the history rows above the screen the seed
// carries (0: unknown).
type GridSeedBeginFn = unsafe extern "C" fn(*const c_char, i64);
type GridSeedEndFn = unsafe extern "C" fn(*const c_char);

/// The library's entry points (contracts 2, 7 and 8), every one required.
struct Library {
    /// Keeps the image loaded for the life of the process.
    _handle: libloading::Library,
    create: GridCreateFn,
    apply: GridApplyFn,
    feed: GridFeedFn,
    set_overlays: GridOverlaysFn,
    destroy: GridDestroyFn,
    search: GridSearchFn,
    perform: GridPerformFn,
    /// `raum_grid_seed_begin` / `raum_grid_seed_end`, around every seed, so
    /// the viewport keeps its distance from the bottom, the library knows a
    /// seed landed and how many rows it carries (it picks the terminal's
    /// memory for them) ([`RouteFeed::finish`]).
    seed_begin: GridSeedBeginFn,
    seed_end: GridSeedEndFn,
}

const LIBRARY_FILE: &str = "libRaumTerm.dylib";
/// Ghostty's resource bundle. Ghostty's `Bundle.module` traps when its first
/// terminal starts without it, so a library without it is not loaded.
const GHOSTTY_RESOURCES: &str = "GhosttyKit_GhosttyTerminal.bundle";
/// The grid's own resource bundle (the chrome font), beside Ghostty's. The
/// grid falls back to the system monospaced font without it, so a missing
/// one is logged as an error but does not stop the library from loading.
const CHROME_RESOURCES: &str = "RaumTerm_RaumTerm.bundle";

/// A library candidate: the dylib and the Ghostty resource bundle it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    library: PathBuf,
    resources: PathBuf,
}

impl Candidate {
    /// The dylib exists and its resource bundle is a directory; otherwise
    /// which of them is missing, as a sentence for the user.
    fn check(&self) -> Result<(), String> {
        if !self.library.is_file() {
            return Err(format!(
                "The native terminal library is missing ({}).",
                self.library.display()
            ));
        }
        if !self.resources.is_dir() {
            return Err(format!(
                "Ghostty's resource bundle is missing ({}).",
                self.resources.display()
            ));
        }
        let chrome = self.resources.with_file_name(CHROME_RESOURCES);
        if !chrome.is_dir() {
            tracing::error!(
                path = %chrome.display(),
                "native_term: the grid's resource bundle is missing; its chrome falls back to the \
                 system monospaced font"
            );
        }
        Ok(())
    }
}

/// The library inside the app bundle an executable runs from: for
/// `<X>.app/Contents/MacOS/<exe>`, `Contents/Frameworks/libRaumTerm.dylib`
/// and `Contents/Resources/GhosttyKit_GhosttyTerminal.bundle`. `None` when
/// the executable is not inside an `.app`.
fn bundled_candidate(exe: &Path) -> Option<Candidate> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let named = |dir: &Path, name: &str| dir.file_name().is_some_and(|n| n == name);
    if !named(macos, "MacOS")
        || !named(contents, "Contents")
        || app.extension().is_none_or(|ext| ext != "app")
    {
        return None;
    }
    Some(Candidate {
        library: contents.join("Frameworks").join(LIBRARY_FILE),
        resources: contents.join("Resources").join(GHOSTTY_RESOURCES),
    })
}

/// The Swift build's output in this source tree (debug builds only: the
/// path is the build machine's), with its resource bundle beside it. The
/// directory `task native:build`'s `swift build --show-bin-path` names.
#[cfg(debug_assertions)]
fn in_tree_candidate() -> Candidate {
    let dir = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../native/RaumTerm/.build/out/Products/Release"
    ));
    Candidate {
        library: dir.join(LIBRARY_FILE),
        resources: dir.join(GHOSTTY_RESOURCES),
    }
}

/// Which library to load (`native/PLAN.md`, "Clarifications (native-build)",
/// `library_path()`, final rule), pure: `exe` is the canonical running
/// executable, `explicit` the `RAUM_NATIVE_TERM_DYLIB` override and
/// `in_tree` the source-tree build output — both always `None` in a release
/// build, which therefore loads only from its own bundle. First rule that
/// applies: the override (that path, nothing else); running from an `.app`,
/// its bundled library if `check` passes; otherwise the in-tree output if it
/// passes. `Err`: why there is no library to load, as a sentence for the
/// user.
fn choose_library(
    exe: Option<&Path>,
    explicit: Option<PathBuf>,
    in_tree: Option<Candidate>,
    check: impl Fn(&Candidate) -> Result<(), String>,
) -> Result<PathBuf, String> {
    if let Some(explicit) = explicit {
        return Ok(explicit);
    }
    let candidate = match (exe.and_then(bundled_candidate), in_tree) {
        (Some(bundled), _) => bundled,
        (None, Some(in_tree)) => in_tree,
        (None, None) => {
            return Err(match exe {
                Some(exe) => format!(
                    "raum is not running from its app bundle ({}), where its native terminal \
                     library lives.",
                    exe.display()
                ),
                None => "raum could not find its own executable, so it cannot find its native \
                         terminal library."
                    .to_string(),
            });
        }
    };
    check(&candidate)?;
    Ok(candidate.library)
}

/// The library this process loads (see [`choose_library`]).
fn library_path() -> Result<PathBuf, String> {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.canonicalize().ok());
    #[cfg(debug_assertions)]
    let (explicit, in_tree) = (
        std::env::var_os("RAUM_NATIVE_TERM_DYLIB")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
        Some(in_tree_candidate()),
    );
    #[cfg(not(debug_assertions))]
    let (explicit, in_tree) = (None, None);
    choose_library(exe.as_deref(), explicit, in_tree, Candidate::check)
}

/// The native library, loaded on first use and kept for the process; `Err`
/// says why it is not loaded (logged once).
fn library() -> Result<&'static Library, &'static str> {
    static LIBRARY: OnceLock<Result<Library, String>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| {
            let loaded = library_path().and_then(|path| load(&path));
            if let Err(reason) = &loaded {
                tracing::error!(%reason, "native_term: native terminal library not loaded");
            }
            loaded
        })
        .as_ref()
        .map_err(String::as_str)
}

/// The library, or the error every command that needs it answers.
fn require_library() -> Result<&'static Library, String> {
    library().map_err(unavailable)
}

/// Whether the native library loaded (at app setup, [`start`]).
pub(crate) fn library_loaded() -> bool {
    library().is_ok()
}

/// The error a command that needs the library answers without it.
fn unavailable(reason: &str) -> String {
    format!("unavailable: the native terminal library is not loaded. {reason}")
}

/// Refuse to create, attach or respawn a session while the native library is
/// not loaded: no terminal could draw it, and the user sees the reinstall
/// screen instead of the grid (`terminal_spawn`, `terminal_reattach` and the
/// commands built on it).
pub(crate) fn ensure_library() -> Result<(), String> {
    require_library().map(|_| ())
}

fn load(path: &Path) -> Result<Library, String> {
    // SAFETY: loading a dynamic library runs its initializers. This is raum's
    // own library built from `native/RaumTerm`; the symbols below are declared
    // there with exactly these C signatures.
    let handle = unsafe { libloading::Library::new(path) }.map_err(|error| {
        format!(
            "The native terminal library ({}) could not be loaded: {error}",
            path.display()
        )
    })?;
    // SAFETY: as above — each symbol is looked up with its declared type and
    // the function pointers are only used while `handle` keeps the image
    // mapped (it moves into the returned `Library`).
    let symbols = unsafe {
        (|| {
            Ok::<_, libloading::Error>((
                *handle.get::<GridCreateFn>(b"raum_grid_create\0")?,
                *handle.get::<GridApplyFn>(b"raum_grid_apply\0")?,
                *handle.get::<GridFeedFn>(b"raum_grid_feed\0")?,
                *handle.get::<GridOverlaysFn>(b"raum_grid_set_overlays\0")?,
                *handle.get::<GridDestroyFn>(b"raum_grid_destroy\0")?,
                *handle.get::<GridSearchFn>(b"raum_grid_search\0")?,
                *handle.get::<GridPerformFn>(b"raum_grid_perform\0")?,
                *handle.get::<GridSeedBeginFn>(b"raum_grid_seed_begin\0")?,
                *handle.get::<GridSeedEndFn>(b"raum_grid_seed_end\0")?,
            ))
        })()
    };
    let (create, apply, feed, set_overlays, destroy, search, perform, seed_begin, seed_end) =
        symbols.map_err(|error| {
            format!(
                "The native terminal library ({}) does not match this raum: {error}",
                path.display()
            )
        })?;
    tracing::info!(path = %path.display(), "native_term: library loaded");
    Ok(Library {
        _handle: handle,
        create,
        apply,
        feed,
        set_overlays,
        destroy,
        search,
        perform,
        seed_begin,
        seed_end,
    })
}

/// Per-session slot holding where its output goes: 0 = nowhere (not drawn by
/// the grid), anything else = the grid route ([`grid_feeds`]) of a session
/// drawn natively. Bridges hold the `Arc`, so routing a session after its
/// bridge exists still reaches it.
fn slots() -> &'static Mutex<HashMap<String, Arc<AtomicU64>>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Arc<AtomicU64>>>> = OnceLock::new();
    SLOTS.get_or_init(Mutex::default)
}

static APP: OnceLock<AppHandle> = OnceLock::new();
/// Grid routes count up from 1; 0 means "not drawn".
static NEXT_ROUTE: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
struct GridState {
    /// `raum_grid_create` has run (and `raum_grid_destroy` has not since).
    created: bool,
    /// Session → its route, for every session the latest snapshot draws
    /// natively (`nativeBody: true`).
    routes: HashMap<String, u64>,
    /// Native-body sessions whose terminal has not reported a size yet.
    awaiting_first_size: HashSet<String>,
    /// The size each native terminal last reported (cols, rows).
    sizes: HashMap<String, (u16, u16)>,
}

fn grid_state() -> &'static Mutex<GridState> {
    static STATE: OnceLock<Mutex<GridState>> = OnceLock::new();
    STATE.get_or_init(Mutex::default)
}

/// One route: the native terminal a session's output goes to, and the gate
/// a seed closes while it captures (see `native_seed.rs`).
#[derive(Debug)]
struct RouteFeed {
    route: u64,
    name: CString,
    gate: Mutex<Gate>,
    /// How much of the session's tmux history this route's terminal holds
    /// and how deep its next seed goes (contract 8). Per route, so a
    /// recreated terminal starts over at 10 000 rows.
    history: Mutex<seed::History>,
}

/// At most one `output-activity` event per session this often while output
/// flows. The web's recency stamp (`markOutput`) keeps 250 ms of resolution
/// and auto-dock thinks in minutes, so a second loses nothing.
const OUTPUT_ACTIVITY_EVERY: Duration = Duration::from_secs(1);

/// Tell the web that `session_id` printed something: the web stamps a pane's
/// output recency (`markOutput`) from it, and auto-dock leaves a recently
/// busy pane alone. Called by the session's bridge for every chunk, whether
/// the grid draws the session or not (a parked shell that prints is busy);
/// sent at most once a second while output flows (`reported`: the bridge's
/// stamp of its last report), nothing while the session is quiet.
/// `output-activity` (`sessionId`) as a `native-grid:event`.
pub(crate) fn report_output_activity<R: tauri::Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    reported: &AtomicU64,
) {
    let now = u64::try_from(activity_origin().elapsed().as_millis()).unwrap_or(u64::MAX);
    if !claim_activity_report(reported, now) {
        return;
    }
    let event = serde_json::json!({ "type": "output-activity", "sessionId": session_id });
    if let Err(error) = app.emit("native-grid:event", event) {
        tracing::debug!(%error, "native_term: emitting output activity failed");
    }
}

fn activity_origin() -> Instant {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    *ORIGIN.get_or_init(Instant::now)
}

/// Whether output arriving at `now_ms` is reported, given the time of the
/// last report: the first chunk after a quiet second is (leading edge), the
/// rest of that second is not. Claims the report with a compare-and-swap,
/// so two bridge threads never both report.
fn claim_activity_report(reported: &AtomicU64, now_ms: u64) -> bool {
    let last = reported.load(Ordering::Relaxed);
    let every = u64::try_from(OUTPUT_ACTIVITY_EVERY.as_millis()).unwrap_or(u64::MAX);
    if last != 0 && now_ms.saturating_sub(last) < every {
        return false;
    }
    reported
        .compare_exchange(last, now_ms.max(1), Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
}

/// Route → its feed, read by bridge threads on every chunk.
fn grid_feeds() -> &'static RwLock<HashMap<u64, Arc<RouteFeed>>> {
    static FEEDS: OnceLock<RwLock<HashMap<u64, Arc<RouteFeed>>>> = OnceLock::new();
    FEEDS.get_or_init(RwLock::default)
}

/// Tell the library a seed that replaces `name`'s content and carries `rows`
/// history rows starts.
fn seed_begin(name: &CStr, rows: i64) {
    #[cfg(test)]
    fed::record(name, fed::Fed::Begin(rows));
    let Ok(lib) = library() else { return };
    // SAFETY: `name` is NUL-terminated and valid for the call; the library
    // copies it.
    unsafe { (lib.seed_begin)(name.as_ptr(), rows) }
}

/// Tell the library the seed [`seed_begin`] announced has been fed.
fn seed_end(name: &CStr) {
    #[cfg(test)]
    fed::record(name, fed::Fed::End);
    let Ok(lib) = library() else { return };
    // SAFETY: as in `seed_begin`.
    unsafe { (lib.seed_end)(name.as_ptr()) }
}

/// What tests see of the calls into the library, per terminal: the order of
/// seed begins, ends and fed bytes (the library itself is absent in tests).
#[cfg(test)]
mod fed {
    use std::collections::HashMap;
    use std::ffi::CStr;
    use std::sync::{Mutex, OnceLock};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum Fed {
        Begin(i64),
        Bytes(Vec<u8>),
        End,
    }

    fn log() -> &'static Mutex<HashMap<String, Vec<Fed>>> {
        static LOG: OnceLock<Mutex<HashMap<String, Vec<Fed>>>> = OnceLock::new();
        LOG.get_or_init(Mutex::default)
    }

    pub(super) fn record(name: &CStr, fed: Fed) {
        if let Ok(mut log) = log().lock() {
            log.entry(name.to_string_lossy().into_owned())
                .or_default()
                .push(fed);
        }
    }

    /// Everything fed to `session` so far, and forget it.
    pub(super) fn take(session: &str) -> Vec<Fed> {
        log()
            .lock()
            .ok()
            .and_then(|mut log| log.remove(session))
            .unwrap_or_default()
    }
}

/// Hand bytes to the library's terminal for `name`.
fn raw_feed(name: &CStr, bytes: &[u8]) {
    #[cfg(test)]
    fed::record(name, fed::Fed::Bytes(bytes.to_vec()));
    let Ok(lib) = library() else { return };
    let Ok(len) = isize::try_from(bytes.len()) else {
        return;
    };
    // SAFETY: `name` is NUL-terminated and `bytes` is valid for `len` bytes
    // for the duration of the call; the library copies both.
    unsafe { (lib.feed)(name.as_ptr(), bytes.as_ptr(), len) }
}

impl RouteFeed {
    fn new(route: u64, name: CString) -> Self {
        Self {
            route,
            name,
            gate: Mutex::new(Gate::default()),
            history: Mutex::new(seed::History::default()),
        }
    }

    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn history(&self) -> MutexGuard<'_, seed::History> {
        self.history.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A chunk of live output: to the terminal, or held while a seed runs.
    /// Under the gate's lock, so it cannot overtake a seed being released.
    fn deliver(&self, bytes: &[u8]) {
        self.gate().deliver(bytes, &mut |b| raw_feed(&self.name, b));
    }

    fn hold(&self) {
        self.gate().hold();
    }

    fn mark(&self) -> u64 {
        self.gate().mark()
    }

    fn last_arrival(&self) -> Option<Instant> {
        self.gate().last_arrival()
    }

    /// Still the session's route (not released, not replaced).
    fn is_current(&self) -> bool {
        grid_feeds().read().is_ok_and(|feeds| {
            feeds
                .get(&self.route)
                .is_some_and(|f| f.route == self.route)
        })
    }

    /// End a hold with `seed` followed by the chunks held since `keep_from`.
    /// A route that is no longer current drops everything (its terminal is
    /// gone, or belongs to a newer route of the session now). True when the
    /// hold lost chunks it should have kept (the caller repaints).
    ///
    /// Every seed — first seed, re-seed, deeper seed, replay — goes between
    /// `raum_grid_seed_begin` and `raum_grid_seed_end` (contract 8): begin,
    /// the whole seed in ONE feed, end, back to back under the gate's lock,
    /// so no live chunk lands between them; the chunks held after the cut
    /// follow the end. The library keeps the viewport the same distance from
    /// the bottom (a terminal at the bottom stays there) and learns that a
    /// seed landed, which re-arms its `history-request`. Called after the
    /// capture, so the viewport it keeps is the one the user last saw.
    ///
    /// `rows`: the history rows above the screen the seed carries, for the
    /// library to size the terminal by (0: unknown). `pending`: the escape
    /// sequence tmux was in the middle of at an exact cut ([`seed::Gate::seeded`]),
    /// empty when none or the cut was not exact.
    fn finish(&self, seed: Option<&[u8]>, pending: &[u8], rows: i64, keep_from: u64) -> bool {
        let mut gate = self.gate();
        if !self.is_current() {
            gate.discard();
            return false;
        }
        if let Some(seed) = seed.filter(|seed| !seed.is_empty()) {
            seed_begin(&self.name, rows);
            raw_feed(&self.name, seed);
            seed_end(&self.name);
            gate.seeded(pending, &mut |b| raw_feed(&self.name, b));
        }
        gate.finish(None, keep_from, &mut |b| raw_feed(&self.name, b))
    }

    /// End a hold delivering everything held (nothing replaces it).
    fn release(&self) -> bool {
        let mut gate = self.gate();
        if !self.is_current() {
            gate.discard();
            return false;
        }
        gate.release(&mut |b| raw_feed(&self.name, b))
    }

    /// Block until no chunk has arrived for `quiet` (counting from now), or
    /// `cap` passed. Used right after pausing the session's control clients:
    /// tmux sends them nothing more, so this only waits for what was already
    /// on its way through the bridge's reader and coalescer.
    fn wait_quiet(&self, quiet: Duration, cap: Duration) {
        let start = Instant::now();
        loop {
            let since = self.last_arrival().map_or(start, |t| t.max(start));
            if since.elapsed() >= quiet || start.elapsed() >= cap {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Releases a route's hold (delivering what it kept) unless the seed already
/// finished it — so no early return, error or panic leaves a terminal held.
struct HoldGuard(Arc<RouteFeed>);

impl Drop for HoldGuard {
    fn drop(&mut self) {
        if self.0.gate().is_holding() {
            let _ = self.0.release();
        }
    }
}

fn slot_arc(session_id: &str) -> Arc<AtomicU64> {
    // Never a slot outside the map (a bridge would hold one nothing routes).
    let mut slots = slots().lock().unwrap_or_else(PoisonError::into_inner);
    slots
        .entry(session_id.to_string())
        .or_insert_with(|| Arc::new(AtomicU64::new(0)))
        .clone()
}

/// Forget everything the native grid kept for a session that has ended
/// (`cleanup_harness_session`, the one place sessions are forgotten): its
/// route (and with it the terminal's history depth) and terminal size, its
/// output slot, a queued seed, history request or replay, its snapshot
/// schedule, its input queue and mirror membership, and a continuation it
/// was part of. Without this the per-session maps grow with every session
/// ever opened.
///
/// A bridge being torn down may still hold the slot's `Arc`: it is set to 0
/// before it leaves the map, so such a bridge's last chunks go nowhere,
/// never into a grid route, and it cannot put the entry back — only a new
/// bridge or a snapshot naming the session creates a slot.
pub(crate) fn forget_session(session_id: &str) {
    // Through poisoned locks too: a skipped step would leak or misroute.
    release_route(
        &mut grid_state().lock().unwrap_or_else(PoisonError::into_inner),
        session_id,
    );
    if let Some(slot) = slots()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(session_id)
    {
        slot.store(0, Ordering::Relaxed);
    }
    let mut jobs = jobs().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(slot) = jobs.get_mut(session_id) {
        // A running worker finds nothing more to do and removes the entry.
        slot.pending = None;
        if !slot.running {
            jobs.remove(session_id);
        }
    }
    drop(jobs);
    if let Ok(mut tracks) = tracks().lock() {
        tracks.remove(session_id);
    }
    if let Ok(mut continued) = continuations().lock() {
        continued.remove(session_id);
    }
    snapshots::forget(session_id);
    input::forget(session_id);
}

/// Delete a closed session's reboot snapshot after any write of it already
/// in flight (`native_snapshots::delete`). Blocking.
pub(crate) fn delete_snapshot(session_id: &str) -> std::io::Result<()> {
    snapshots::delete(session_id)
}

/// The slot a bridge reads on every chunk to find where this session's output
/// goes. Called once per bridge, when it is built.
///
/// A bridge being (re)built for a session the grid already draws (a webview
/// reload, a recovery, a remounted pane) attaches with an in-band paint of
/// tmux's screen meant for an empty terminal — and may first resize tmux to
/// the caller's idea of the size. Hold the route now so that paint never
/// reaches the native terminal, and queue a seed: once the
/// new bridge has delivered its first frame, the seed puts tmux back to the
/// native size and re-seeds the terminal from tmux, cut exactly against the
/// new bridge's stream.
pub fn slot(session_id: &str) -> Arc<AtomicU64> {
    // A bridge means a live session, also one forgotten earlier under the
    // same id (re-adopted after a failed reattach): its keys count again.
    input::revive(session_id);
    let slot = slot_arc(session_id);
    if slot.load(Ordering::Relaxed) != 0
        && let Some(app) = APP.get()
        && let Some((route, _)) = route_and_size(session_id)
    {
        route.hold();
        request_job(app, session_id, Job::seed(Some(Instant::now())));
    }
    slot
}

/// True while `session_id` is drawn by the native grid (which then owns its
/// size). False again as soon as a snapshot stops marking it native.
pub fn is_attached(session_id: &str) -> bool {
    slots().lock().is_ok_and(|slots| {
        slots
            .get(session_id)
            .is_some_and(|slot| slot.load(Ordering::Relaxed) != 0)
    })
}

/// Hand a chunk of program output to the native terminal behind `route` (a
/// non-zero slot value). Called from bridge threads.
pub fn feed(route: u64, bytes: &[u8]) {
    // Clone the feed out and drop the map lock before delivering: routes are
    // updated on the main thread under the write lock, and the library may
    // hop to the main thread itself.
    let feed = grid_feeds()
        .read()
        .ok()
        .and_then(|feeds| feeds.get(&route).cloned());
    // A route released since the bridge read its slot: the bytes are for a
    // terminal that is gone.
    let Some(feed) = feed else { return };
    feed.deliver(bytes);
}

/// The session's current route and the size its terminal last reported.
/// `None` while it is not routed or has not reported a size.
fn route_and_size(session_id: &str) -> Option<(Arc<RouteFeed>, (u16, u16))> {
    let (route, size) = {
        let grid = grid_state().lock().ok()?;
        (*grid.routes.get(session_id)?, *grid.sizes.get(session_id)?)
    };
    let feed = grid_feeds().read().ok()?.get(&route).cloned()?;
    Some((feed, size))
}

fn native_size(session_id: &str) -> Option<(u16, u16)> {
    grid_state()
        .lock()
        .ok()
        .and_then(|grid| grid.sizes.get(session_id).copied())
}

/// The size a bridge for `session_id` opens at while the native grid draws
/// the session: the size its terminal last reported. A bridge opened (or
/// rebuilt: reattach, respawn, self-heal) at the caller's own guess would
/// resize tmux to that guess and the seed would size it back, so the program
/// drew a wrong-size frame in between. `None` while the session is not
/// routed or its terminal has not reported one yet; the caller uses the size
/// it was given, and the seed's resize stays the safety net either way.
pub fn bridge_size(session_id: &str) -> Option<(u16, u16)> {
    let grid = grid_state().lock().ok()?;
    if !grid.routes.contains_key(session_id) {
        return None;
    }
    grid.sizes.get(session_id).copied()
}

/// [`bridge_size`], waiting up to `wait` while the session is routed but its
/// terminal has not reported a size yet. That is a parked pane being shown
/// again: its pane reattaches as soon as the snapshot that routes the
/// session is applied, and the recreated terminal reports its size a moment
/// later — first its surface's default (47×16), then its real one — so a
/// terminal no seed has landed in yet is waited on until its size holds
/// ([`settled_size`]); opening the bridge at the default would resize tmux
/// to it.
pub async fn bridge_size_soon(session_id: &str, wait: Duration) -> Option<(u16, u16)> {
    let deadline = Instant::now() + wait;
    loop {
        let (route, size, awaiting) = {
            let grid = grid_state().lock().ok()?;
            (
                *grid.routes.get(session_id)?,
                grid.sizes.get(session_id).copied(),
                grid.awaiting_first_size.contains(session_id),
            )
        };
        if let Some(size) = size {
            let fresh = grid_feeds()
                .read()
                .ok()
                .and_then(|feeds| feeds.get(&route).cloned())
                .is_some_and(|feed| feed.history().is_fresh());
            return Some(if fresh {
                settled_size(session_id, size).await
            } else {
                size
            });
        }
        if !awaiting || Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Resize the session's tmux window to what its native terminal reported
/// (every report after the first; the first goes to the seed job).
///
/// The view can report a size before the session's bridge is registered (its
/// pane is still reattaching). Wait for it rather than dropping the
/// size. Each resize takes the session's resize lock, which a concurrent
/// reattach holds for its whole run, so this lands after the reattach's own
/// resizes and the window ends at the native size.
///
/// Every report starts its own task and they reach the resize lock in no
/// particular order, so a task never applies the size it was started with: it
/// applies the latest reported one, and after applying checks that it still is
/// the latest. Whichever task finishes last has therefore applied the newest
/// size. `cols`/`rows` are only the fallback for a session whose size record
/// is already gone.
fn spawn_resize(app: AppHandle, session_id: String, cols: u16, rows: u16) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppHandleState>();
        for _ in 0..RESIZE_ATTEMPTS {
            if !is_attached(&session_id) {
                return;
            }
            let wanted = native_size(&session_id).unwrap_or((cols, rows));
            let (c, r) = (u32::from(wanted.0), u32::from(wanted.1));
            match crate::commands::terminal::resize_session(&state, &session_id, c, r).await {
                Ok(()) if resize_settled(wanted, native_size(&session_id)) => return,
                // A newer size was reported while this one was being applied.
                Ok(()) => {}
                Err(error) if error == "not-found" => {
                    tokio::time::sleep(RESIZE_RETRY_DELAY).await;
                }
                Err(error) => {
                    tracing::warn!(%error, session_id = %session_id, "native_term: resize failed");
                    return;
                }
            }
        }
        tracing::warn!(session_id = %session_id, "native_term: session never became resizable");
    });
}

/// Whether a resize to `applied` leaves tmux at the size the terminal wants:
/// the latest report is still `applied`, or the record is gone (the session
/// left the grid, nothing more to follow).
fn resize_settled(applied: (u16, u16), latest: Option<(u16, u16)>) -> bool {
    latest.is_none_or(|latest| latest == applied)
}

/// Make a full-screen program repaint: tmux only signals it when the window
/// size actually changes, so go one row short and back.
async fn nudge(state: &AppHandleState, session_id: &str, (cols, rows): (u16, u16)) {
    let (cols, rows) = (u32::from(cols), u32::from(rows));
    if rows > 1 {
        let _ = crate::commands::terminal::resize_session(state, session_id, cols, rows - 1).await;
    }
    let _ = crate::commands::terminal::resize_session(state, session_id, cols, rows).await;
}

const RESIZE_ATTEMPTS: u32 = 40;
const RESIZE_RETRY_DELAY: Duration = Duration::from_millis(250);

/// Sessions a contract-1 snapshot draws natively: every tab with
/// `nativeBody: true` and a session id.
fn native_body_sessions(snapshot: &serde_json::Value) -> HashSet<String> {
    let mut out = HashSet::new();
    let panes = snapshot
        .get("panes")
        .and_then(serde_json::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    for pane in panes {
        let tabs = pane
            .get("tabs")
            .and_then(serde_json::Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for tab in tabs {
            let native = tab
                .get("nativeBody")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let session = tab.get("sessionId").and_then(serde_json::Value::as_str);
            if let (true, Some(session)) = (native, session)
                && !session.is_empty()
            {
                out.insert(session.to_string());
            }
        }
    }
    out
}

/// Route `session_id`'s output to the grid, as a terminal that has not
/// reported its size yet (its first report seeds it).
fn claim_route(grid: &mut GridState, session_id: &str) {
    let Ok(name) = CString::new(session_id) else {
        return;
    };
    let slot = slot_arc(session_id);
    let route = NEXT_ROUTE.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut feeds) = grid_feeds().write() {
        // A stale route left in the slot (not in `routes`) goes with it.
        feeds.remove(&slot.load(Ordering::Relaxed));
        feeds.insert(route, Arc::new(RouteFeed::new(route, name)));
    }
    grid.routes.insert(session_id.to_string(), route);
    grid.awaiting_first_size.insert(session_id.to_string());
    slot.store(route, Ordering::Relaxed);
}

/// Stop drawing `session_id` (its tab closed, its pane parked, the grid torn
/// down). From here on its chunks go nowhere and its last native size is
/// forgotten; the bridge, its activity and the reboot snapshot carry on. A
/// snapshot that routes it again gets a new terminal, seeded from tmux.
fn release_route(grid: &mut GridState, session_id: &str) {
    let Some(route) = grid.routes.remove(session_id) else {
        return;
    };
    let slot = slot_arc(session_id);
    // Only clear a slot that still holds this route.
    let _ = slot.compare_exchange(route, 0, Ordering::Relaxed, Ordering::Relaxed);
    if let Ok(mut feeds) = grid_feeds().write() {
        feeds.remove(&route);
    }
    grid.awaiting_first_size.remove(session_id);
    grid.sizes.remove(session_id);
}

/// Make the routes match `wanted` (the sessions a snapshot draws natively):
/// release every routed session not in it, claim every one in it that is not
/// routed yet. A session that stays native keeps its route and its size.
fn reconcile_routes(grid: &mut GridState, wanted: &HashSet<String>) {
    let leaving: Vec<String> = grid
        .routes
        .keys()
        .filter(|session| !wanted.contains(*session))
        .cloned()
        .collect();
    for session in &leaving {
        release_route(grid, session);
    }
    for session in wanted {
        if !grid.routes.contains_key(session) {
            claim_route(grid, session);
        }
    }
}

/// What Rust does with one grid event (contract 3).
#[derive(Debug, PartialEq, Eq)]
enum GridEventAction {
    /// `input`: bytes the user typed, for the session's bridge.
    Input { session_id: String, data: Vec<u8> },
    /// `resize`: the size the session's native terminal now has.
    Resize {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    /// `history-request` (contract 8): the user scrolled to the top of the
    /// terminal; `rows` is how many scrollback rows it holds and `max_rows`
    /// how many a seed into it can carry at its width, each if it said.
    HistoryRequest {
        session_id: String,
        deeper: seed::Deeper,
    },
    /// `history-release` (contract 8): a deep terminal has been at the
    /// bottom for a while; it goes back to the first depth.
    HistoryRelease { session_id: String },
    /// An `input`, `resize` or Rust's own event with nothing usable in it.
    Ignore,
    /// Everything else goes to the web unchanged — every field, and types
    /// this build does not know (`search-result`, `scroll-state`,
    /// `file-drop`, the body `context-menu`, and whatever comes next).
    Forward,
}

/// Rust's own events: never forwarded to the web, even when unusable.
const RUST_EVENTS: [&str; 2] = ["history-request", "history-release"];

/// A non-negative integer field of an event (clamped to `u32`).
fn event_count(event: &serde_json::Value, key: &str) -> Option<u32> {
    event
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
}

fn classify_grid_event(event: &serde_json::Value) -> GridEventAction {
    let session_id = event.get("sessionId").and_then(serde_json::Value::as_str);
    match (
        event.get("type").and_then(serde_json::Value::as_str),
        session_id,
    ) {
        (Some("input"), Some(session_id)) => {
            let data = event
                .get("base64")
                .and_then(serde_json::Value::as_str)
                .and_then(decode_base64);
            match data.filter(|data| !data.is_empty()) {
                Some(data) => GridEventAction::Input {
                    session_id: session_id.to_string(),
                    data,
                },
                None => GridEventAction::Ignore,
            }
        }
        (Some("resize"), Some(session_id)) => {
            let dim = |key: &str| {
                event
                    .get(key)
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|n| u16::try_from(n).ok())
                    .unwrap_or(0)
            };
            let (cols, rows) = (dim("cols"), dim("rows"));
            if cols == 0 || rows == 0 {
                return GridEventAction::Ignore;
            }
            GridEventAction::Resize {
                session_id: session_id.to_string(),
                cols,
                rows,
            }
        }
        (Some("history-request"), Some(session_id)) if !session_id.is_empty() => {
            GridEventAction::HistoryRequest {
                session_id: session_id.to_string(),
                deeper: seed::Deeper {
                    rows: event_count(event, "rows"),
                    max_rows: event_count(event, "maxRows"),
                },
            }
        }
        (Some("history-release"), Some(session_id)) if !session_id.is_empty() => {
            GridEventAction::HistoryRelease {
                session_id: session_id.to_string(),
            }
        }
        (Some(kind), _) if RUST_EVENTS.contains(&kind) => GridEventAction::Ignore,
        _ => GridEventAction::Forward,
    }
}

/// A grid event (contract 3). `input`, `resize`, `history-request` and
/// `history-release` are handled here; every other event goes to the
/// frontend as `native-grid:event`, exactly as the library sent it. Main
/// thread.
extern "C" fn on_grid_event(json: *const c_char) {
    if json.is_null() {
        return;
    }
    // SAFETY: the library passes a NUL-terminated string valid for this call.
    let payload = unsafe { CStr::from_ptr(json) }
        .to_string_lossy()
        .into_owned();
    let Some(app) = APP.get() else { return };
    let Ok(event) = serde_json::from_str::<serde_json::Value>(&payload) else {
        tracing::warn!("native_term: unreadable grid event");
        return;
    };
    match classify_grid_event(&event) {
        GridEventAction::Input { session_id, data } => input::send(app, &session_id, data),
        GridEventAction::Resize {
            session_id,
            cols,
            rows,
        } => {
            let first = grid_state()
                .lock()
                .is_ok_and(|mut grid| record_size(&mut grid, &session_id, cols, rows));
            if first {
                // A terminal that just appeared: size tmux to it and seed it.
                request_job(app, &session_id, Job::seed(None));
            } else {
                spawn_resize(app.clone(), session_id, cols, rows);
            }
        }
        GridEventAction::HistoryRequest { session_id, deeper } => {
            // Whether tmux has older rows is a tmux call: the job decides,
            // off the main thread, in order with the session's other jobs.
            if is_attached(&session_id) {
                request_job(app, &session_id, Job::Deepen(deeper));
            }
        }
        GridEventAction::HistoryRelease { session_id } => {
            if release_history(&session_id) {
                request_job(app, &session_id, Job::seed(None));
            }
        }
        GridEventAction::Ignore => {}
        GridEventAction::Forward => {
            if let Err(error) = app.emit("native-grid:event", event) {
                tracing::warn!(%error, "native_term: emitting grid event failed");
            }
        }
    }
}

/// `history-release`: the session's terminal goes back to the first depth.
/// True when that changes what its next seed carries (the caller re-seeds
/// it, and the library returns it to its small surface).
fn release_history(session_id: &str) -> bool {
    let route = grid_state()
        .lock()
        .ok()
        .and_then(|grid| grid.routes.get(session_id).copied());
    let Some(feed) = route.and_then(|route| grid_feeds().read().ok()?.get(&route).cloned()) else {
        return false;
    };
    feed.history().release()
}

/// Remember the size a native terminal reported. True for the first report
/// since the session was (re)routed to the grid: that terminal is blank.
fn record_size(grid: &mut GridState, session_id: &str, cols: u16, rows: u16) -> bool {
    if !grid.routes.contains_key(session_id) {
        return false;
    }
    grid.sizes.insert(session_id.to_string(), (cols, rows));
    grid.awaiting_first_size.remove(session_id)
}

// ---------------------------------------------------------------------------
// Seed and replay jobs
// ---------------------------------------------------------------------------

/// Per session: whether a worker runs, whether the job it runs carries a
/// history request (see [`seed::takes_request`]), and the job it runs next.
#[derive(Debug, Default)]
struct JobSlot {
    running: bool,
    running_deeper: bool,
    pending: Option<Job>,
}

fn jobs() -> &'static Mutex<HashMap<String, JobSlot>> {
    static JOBS: OnceLock<Mutex<HashMap<String, JobSlot>>> = OnceLock::new();
    JOBS.get_or_init(Mutex::default)
}

/// Queue `job` for `session_id`'s terminal; start its worker if none runs.
/// One worker per session runs jobs one after another, so seeds and replays
/// of one terminal never interleave.
fn request_job(app: &AppHandle, session_id: &str, job: Job) {
    if enqueue_job(session_id, job) {
        let app = app.clone();
        let session_id = session_id.to_string();
        tauri::async_runtime::spawn(job_worker(app, session_id));
    }
}

/// Queue `job` (merged with one already waiting). True when no worker runs
/// for the session: the caller starts one. A history request made while a
/// deeper seed runs is dropped ([`seed::takes_request`]).
fn enqueue_job(session_id: &str, job: Job) -> bool {
    // Never dropped for a poisoned lock: a hold `slot` took waits for it.
    let mut jobs = jobs().lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(slot) = jobs.get(session_id)
        && !seed::takes_request(job, slot.running_deeper)
    {
        tracing::debug!(
            session_id,
            "native_term: history request already being answered"
        );
        return false;
    }
    let slot = jobs.entry(session_id.to_string()).or_default();
    slot.pending = Some(seed::merge_jobs(slot.pending, job));
    !std::mem::replace(&mut slot.running, true)
}

/// The worker's next job. `None` retires the worker: its slot is removed and
/// its guard disarmed under the same lock [`enqueue_job`] takes, so a request
/// either lands before (and is returned here) or finds no worker and starts
/// a new one — and nothing the retired worker does afterwards can touch the
/// new worker's slot.
fn next_job(session_id: &str, done: &mut WorkerDone) -> Option<Job> {
    let mut jobs = jobs().lock().unwrap_or_else(PoisonError::into_inner);
    let job = jobs.get_mut(session_id).and_then(|slot| {
        let job = slot.pending.take();
        slot.running_deeper = job.is_some_and(Job::goes_deeper);
        job
    });
    if job.is_none() {
        jobs.remove(session_id);
        done.armed = false;
    }
    job
}

/// The seed carrying a history request has been handed to the library (or
/// the job gave up): requests are queued again ([`seed::takes_request`]),
/// though the rest of the job still runs.
fn request_answered(session_id: &str) {
    if let Ok(mut jobs) = jobs().lock()
        && let Some(slot) = jobs.get_mut(session_id)
    {
        slot.running_deeper = false;
    }
}

/// Marks a worker stopped when it ends without retiring (it panicked); a
/// job still pending then starts with the next request.
struct WorkerDone {
    session_id: String,
    armed: bool,
}

impl WorkerDone {
    fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            armed: true,
        }
    }
}

impl Drop for WorkerDone {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut jobs = jobs().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = jobs.get_mut(&self.session_id) {
            slot.running = false;
            slot.running_deeper = false;
            if slot.pending.is_none() {
                jobs.remove(&self.session_id);
            }
        }
    }
}

async fn job_worker(app: AppHandle, session_id: String) {
    let mut done = WorkerDone::new(&session_id);
    while let Some(job) = next_job(&session_id, &mut done) {
        match job {
            Job::Seed {
                bridge_since,
                deeper,
            } => run_seed(&app, &session_id, bridge_since, deeper, true).await,
            Job::Deepen(deeper) => {
                run_seed(&app, &session_id, None, Some(deeper), false).await;
            }
            Job::Replay => run_replay(&app, &session_id).await,
        }
    }
}

/// How long a seed for a bridge being built waits for that bridge's first
/// frame before capturing anyway.
const BRIDGE_FIRST_FRAME_WAIT: Duration = Duration::from_secs(5);

/// Seed the session's native terminal: size tmux to it, then reset it and
/// feed tmux's history and screen, cut exactly against the live stream; or,
/// with no tmux session left, show the stored snapshot.
///
/// `deeper`: a history request first raises the terminal's depth if tmux
/// has rows older than it holds ([`deepen_blocking`]). `required`: seed even
/// when it did not (a seed for a new terminal or a new bridge); otherwise
/// (a bare history request) nothing happens then — no hold, no capture.
async fn run_seed(
    app: &AppHandle,
    session_id: &str,
    bridge_since: Option<Instant>,
    deeper: Option<seed::Deeper>,
    required: bool,
) {
    let Some((route, mut size)) = route_and_size(session_id) else {
        return;
    };
    if route.history().is_fresh() {
        // A new terminal first reports its surface's default size, then its
        // real one ~30 ms later; resizing tmux to the first would reflow its
        // history and have the program repaint at a width nobody sees.
        size = settled_size(session_id, size).await;
    }
    if let Some(deeper) = deeper {
        let tmux = app.state::<AppHandleState>().tmux.clone();
        let id = session_id.to_string();
        let deepening = route.clone();
        let deepened = tauri::async_runtime::spawn_blocking(move || {
            deepen_blocking(&tmux, &id, &deepening, deeper)
        })
        .await
        .unwrap_or(false);
        if !deepened && !required {
            return;
        }
    }
    // A new bridge's attach paint must never reach the terminal, so its
    // seed holds from here (`slot` already did); so does a seed of at most
    // 10 000 rows, as before. A deeper one holds only once its older rows
    // are captured (`seed_blocking`): live output keeps flowing meanwhile.
    if bridge_since.is_some() || route.history().window() <= seed::SEED_HISTORY_LINES {
        route.hold();
    }
    let _guard = HoldGuard(route.clone());
    if let Some(since) = bridge_since {
        // The new bridge's first frame — its attach paint — is held from
        // here; capturing after it means the seed replaces it.
        let deadline = Instant::now() + BRIDGE_FIRST_FRAME_WAIT;
        while route.last_arrival().is_none_or(|t| t <= since)
            && Instant::now() < deadline
            && route.is_current()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    if !route.is_current() {
        return;
    }
    let state = app.state::<AppHandleState>();
    let has_bridge = state
        .terminals
        .lock()
        .is_ok_and(|reg| reg.get_bridge(session_id).is_some());
    if has_bridge {
        // A reattach in flight holds the session's resize lock until it is
        // done, so this also waits for it.
        let result = crate::commands::terminal::resize_session(
            &state,
            session_id,
            u32::from(size.0),
            u32::from(size.1),
        )
        .await;
        if let Err(error) = result
            && error != "not-found"
        {
            tracing::warn!(%error, session_id, "native_term: seed resize failed");
        }
    }
    // The user may have resized meanwhile.
    let size = native_size(session_id).unwrap_or(size);
    let tmux = state.tmux.clone();
    let seeding = route.clone();
    let id = session_id.to_string();
    // The bridge's control client, whose `%pause` marks the exact end of
    // what it was sent before the cut.
    let control = state
        .terminals
        .lock()
        .ok()
        .and_then(|reg| reg.get_bridge(session_id));
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        seed_blocking(&tmux, &id, &seeding, size, control.as_ref())
    })
    .await
    .unwrap_or(SeedOutcome::Failed);
    // The seed is with the library (or none came): a request made from now
    // on is about what it shows, so it is queued again — also while the
    // post-seed resize below still waits for the resize lock.
    request_answered(session_id);
    tracing::debug!(session_id, ?outcome, "native_term: seed");
    // The terminal may have been resized while the seed ran: everything
    // below ends with tmux at its latest size.
    let latest = native_size(session_id).unwrap_or(size);
    match outcome {
        SeedOutcome::Seeded => {}
        SeedOutcome::Missing => {
            let id = session_id.to_string();
            let replaying = route.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || replay_blocking(&id, &replaying))
                .await;
        }
        SeedOutcome::SeededAlternate => {
            // A terminal that just appeared shows tmux's copy of the
            // program's frame; have the program repaint it itself, as before
            // the frame was seeded (what a capture cannot carry, such as
            // hyperlinks, comes back). A new bridge needs no repaint: its
            // own attach paint was the same capture.
            if bridge_since.is_none() {
                nudge(&state, session_id, latest).await;
            }
        }
        SeedOutcome::Failed => {
            route.release();
            nudge(&state, session_id, latest).await;
        }
    }
    // A resize that landed during the seed went to tmux under the resize
    // lock, but the seed's own settling (`settle_size`) does not take that
    // lock: its resize can land after one of the user's (A → B → A while
    // the seed ran, settle's B last), so tmux ends at a size the terminal no
    // longer has even when the terminal's size looks unchanged. Size tmux
    // to the terminal again, through the lock, after every seed; at the
    // size tmux already has this changes nothing.
    if post_seed_resize(has_bridge, outcome) {
        let result = crate::commands::terminal::resize_session(
            &state,
            session_id,
            u32::from(latest.0),
            u32::from(latest.1),
        )
        .await;
        if let Err(error) = result
            && error != "not-found"
        {
            tracing::warn!(%error, session_id, "native_term: post-seed resize failed");
        }
    }
}

/// How long a terminal's reported size must hold before its first seed
/// resizes tmux to it, and the longest that seed waits for that.
const SIZE_SETTLE: Duration = Duration::from_millis(50);
const SIZE_SETTLE_CAP: Duration = Duration::from_millis(300);

/// The terminal's size once it has held for [`SIZE_SETTLE`] (at most
/// [`SIZE_SETTLE_CAP`] from now), starting from `size`.
async fn settled_size(session_id: &str, size: (u16, u16)) -> (u16, u16) {
    let start = Instant::now();
    let (mut last, mut since) = (size, start);
    while start.elapsed() < SIZE_SETTLE_CAP {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let now = native_size(session_id).unwrap_or(last);
        if now != last {
            (last, since) = (now, Instant::now());
        } else if since.elapsed() >= SIZE_SETTLE {
            break;
        }
    }
    last
}

/// Whether a seed ends with tmux sized to the terminal through the resize
/// lock: always, unless there is no bridge to resize or no tmux session.
fn post_seed_resize(has_bridge: bool, outcome: SeedOutcome) -> bool {
    has_bridge && outcome != SeedOutcome::Missing
}

/// Session → the history of the session it continues
/// (`native_grid_replay_snapshot`), shown above its own in every seed that
/// reaches back to its first row (`seed::continues_above`) and carried in
/// its snapshots.
///
/// `None` for a session known in this run not to continue one. A session
/// not in the map yet is looked up in its own snapshot once
/// ([`continuation`]): the link lives there, so it survives an app restart.
fn continuations() -> &'static Mutex<Continuations> {
    static CONTINUATIONS: OnceLock<Mutex<Continuations>> = OnceLock::new();
    CONTINUATIONS.get_or_init(Mutex::default)
}

/// Session → the history it continues (`None`: it continues nothing).
type Continuations = HashMap<String, Option<Arc<[u8]>>>;

/// The history `session_id` continues, if any. Blocking (the first lookup
/// in a run reads the session's snapshot): call it on the blocking pool.
fn continuation(session_id: &str) -> Option<Arc<[u8]>> {
    continuation_in(&snapshots::Disk, session_id)
}

/// [`continuation`], looking in `store`. After an app restart (tmux alive)
/// the map is empty, but the session's snapshot still starts with the
/// continued history, up to `snapshots::CONTINUED_MARK`: read it back once,
/// or every later snapshot would be written without it and the old rows
/// would be gone for good.
fn continuation_in(store: &impl snapshots::Store, session_id: &str) -> Option<Arc<[u8]>> {
    if let Some(known) = continuations()
        .lock()
        .ok()
        .and_then(|map| map.get(session_id).cloned())
    {
        return known;
    }
    let found = match store.load(session_id) {
        Ok(Some(snapshot)) => snapshots::continued_part(&snapshot).map(Arc::from),
        Ok(None) => None,
        Err(error) => {
            tracing::debug!(%error, session_id, "native_term: reading the snapshot failed");
            None
        }
    };
    if found.is_some() {
        tracing::info!(
            session_id,
            "native_term: continued history read back from the snapshot"
        );
    }
    // A registration meanwhile wins.
    continuations()
        .lock()
        .map(|mut map| {
            map.entry(session_id.to_string())
                .or_insert(found.clone())
                .clone()
        })
        .unwrap_or(found)
}

/// Record that `session_id` continues `from_session_id` (see
/// [`native_grid_replay_snapshot`]). False — a no-op — when the old session
/// has no usable snapshot.
fn register_continuation(session_id: &str, from_session_id: &str) -> bool {
    register_continuation_in(&snapshots::Disk, session_id, from_session_id)
}

/// [`register_continuation`] with snapshots in `store`. The old snapshot
/// keeps only its text and colours ([`seed::earlier_history`]).
fn register_continuation_in(
    store: &impl snapshots::Store,
    session_id: &str,
    from_session_id: &str,
) -> bool {
    let snapshot = match store.load(from_session_id) {
        Ok(Some(bytes)) if !bytes.is_empty() => bytes,
        Ok(_) => return false,
        Err(error) => {
            tracing::debug!(%error, from_session_id, "native_term: no snapshot to continue");
            return false;
        }
    };
    let Some(earlier) =
        seed::earlier_history(&snapshot, snapshots::SNAPSHOT_HISTORY_LINES as usize)
    else {
        return false;
    };
    if let Err(error) = snapshots::persist_continuation(store, session_id, &earlier) {
        tracing::warn!(%error, session_id, "native_term: storing the continued history failed");
    }
    if let Ok(mut map) = continuations().lock() {
        map.insert(session_id.to_string(), Some(Arc::from(earlier)));
    }
    tracing::info!(
        session_id,
        from_session_id,
        "native_term: session continues an earlier one"
    );
    true
}

/// A history request (contract 8), on the blocking pool: ask tmux how many
/// history rows the pane has and raise the terminal's depth if some are
/// older than it holds. False — nothing to seed — when none are, when no
/// seed has landed in this terminal yet, when the pane is on the alternate
/// screen (a full-screen program: the terminal shows no scrollback there,
/// and tmux collects none), or when the session is gone.
fn deepen_blocking(
    tmux: &TmuxManager,
    session_id: &str,
    route: &RouteFeed,
    deeper: seed::Deeper,
) -> bool {
    let target = match tmux.seed_target(session_id) {
        Ok(Some(target)) => target,
        Ok(None) => return false,
        Err(error) => {
            tracing::debug!(%error, session_id, "native_term: history lookup failed");
            return false;
        }
    };
    if target.alternate_on {
        return false;
    }
    let continued = continuation(session_id).is_some();
    let depth = route
        .history()
        .deepen(target.history_size, deeper, continued);
    tracing::debug!(
        session_id,
        history = target.history_size,
        rows = ?deeper.rows,
        max_rows = ?deeper.max_rows,
        ?depth,
        "native_term: history request"
    );
    depth.is_some()
}

/// A session waiting for Recover (its pane is gone): show its stored
/// snapshot, and leave no hold behind ([`replay_step`]).
async fn run_replay(app: &AppHandle, session_id: &str) {
    // A terminal that has not reported its size is not on screen yet; its
    // first size runs a seed, which replays as well when the pane is gone.
    let Some((route, _)) = route_and_size(session_id) else {
        return;
    };
    let live = app
        .state::<AppHandleState>()
        .terminals
        .lock()
        .is_ok_and(|reg| reg.get_bridge(session_id).is_some());
    let holding = route.gate().is_holding();
    match replay_step(live, holding, seed_pending(session_id)) {
        ReplayStep::Nothing => {}
        ReplayStep::Seed => run_seed(app, session_id, None, None, true).await,
        ReplayStep::Replay { release_hold } => {
            let _guard = release_hold.then(|| HoldGuard(route.clone()));
            let id = session_id.to_string();
            let _ =
                tauri::async_runtime::spawn_blocking(move || replay_blocking(&id, &route)).await;
        }
    }
}

/// What a replay job does ([`replay_step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayStep {
    /// The session is live and nothing waits on this job.
    Nothing,
    /// The session is live and its route is held for a seed no job will run:
    /// seed it now.
    Seed,
    /// Show the stored snapshot; then end a hold still on, unless a queued
    /// seed owns it.
    Replay { release_hold: bool },
}

/// A replay job's step. A live session came back (Recover was quick): its
/// new bridge held the route ([`slot`]) and queued a seed, which this replay
/// may have replaced in the queue ([`seed::merge_jobs`]); then the seed is
/// run here, at once (no wait for the bridge's first frame: it is live). A
/// dead one shows its snapshot, and the hold always ends — with no snapshot
/// it would otherwise stay until the next bridge — unless a seed is queued
/// behind this job, which ends it itself.
fn replay_step(live: bool, holding: bool, seed_pending: bool) -> ReplayStep {
    match (live, holding && !seed_pending) {
        (true, true) => ReplayStep::Seed,
        (true, false) => ReplayStep::Nothing,
        (false, _) => ReplayStep::Replay {
            release_hold: !seed_pending,
        },
    }
}

/// Whether a seed is queued for `session_id`'s terminal (not running).
fn seed_pending(session_id: &str) -> bool {
    jobs()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(session_id)
        .and_then(|slot| slot.pending)
        .is_some_and(|job| matches!(job, Job::Seed { .. }))
}

/// Replace the terminal's content with the session's stored snapshot. False
/// when there is none (the terminal is left as it is).
fn replay_blocking(session_id: &str, route: &RouteFeed) -> bool {
    let snapshot = match snapshot_store::load(session_id) {
        Ok(Some(bytes)) if !bytes.is_empty() => bytes,
        Ok(_) => return false,
        Err(error) => {
            tracing::warn!(%error, session_id, "native_term: loading snapshot failed");
            return false;
        }
    };
    route.hold();
    let mark = route.mark();
    // None of the session's tmux rows are shown any more: the next live
    // seed starts over.
    route.history().cleared();
    // Its rows above the screen, for the library to size the terminal by.
    let rows = native_size(session_id).map_or(0, |(cols, height)| {
        seed::rows_at_width(&snapshot, cols).saturating_sub(u32::from(height))
    });
    route.finish(
        Some(&seed::build_replay(&snapshot)),
        &[],
        i64::from(rows),
        mark,
    );
    tracing::info!(session_id, "native_term: replayed stored snapshot");
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeedOutcome {
    /// The terminal shows tmux's history and screen; the hold is finished.
    Seeded,
    /// The pane is on the alternate screen (a full-screen program runs): the
    /// terminal holds tmux's normal buffer under the program's frame, on its
    /// alternate screen; the hold is finished.
    SeededAlternate,
    /// tmux has no such session (or no server).
    Missing,
    /// No seed; the terminal may have missed output (the hold is still on).
    Failed,
}

/// Fallback drain (no control handle, or its `%pause` never showed): how
/// long the bridge must stay silent before the cut is taken (what was
/// already in its reader and coalescer arrives meanwhile).
const DRAIN_QUIET: Duration = Duration::from_millis(50);
const DRAIN_CAP: Duration = Duration::from_secs(1);
/// How long the exact drain waits for the bridge to deliver everything
/// before its `%pause` (normally a few ms).
const FENCE_WAIT: Duration = Duration::from_millis(500);
const SEED_ATTEMPTS: u32 = 2;

/// Block until `control` has delivered every byte tmux sent it before the
/// `%pause` that follows `since`; false after `cap`.
fn wait_for_pause_fence(control: &ControlBridgeHandle, since: u64, cap: Duration) -> bool {
    let start = Instant::now();
    loop {
        if control.delivered_past_pause(since) {
            return true;
        }
        if start.elapsed() >= cap {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The seed protocol, on the blocking pool, with the route held.
///
/// 1. Look the pane up: its id, screen mode, size, history size and the
///    control clients (bridges) streaming it.
/// 2. Pause those clients for the pane (`refresh-client -A %N:pause`): tmux
///    stops sending them its output and discards what it had queued.
/// 3. Wait for what was already on its way to arrive (it is held, and the
///    capture below contains it): until the bridge has delivered everything
///    before tmux's in-band `%pause` (exact), or — without a control handle,
///    or with no `%pause` within [`FENCE_WAIT`] — until it has been quiet for
///    [`DRAIN_QUIET`].
/// 4. Take the mark, then in ONE tmux command list: the modes, the capture
///    of history + screen (on the alternate screen: history + the normal
///    screen saved under it, and the program's frame), and the continue of
///    every paused client. tmux reads no pane output in between, so the
///    capture holds exactly what the clients were sent or lost before, and
///    they are sent exactly what comes after.
/// 5. Release the hold with the seed, then the chunks held after the mark.
///
/// A deep window (history on demand) is taken in two phases, so the hold
/// and the time tmux serves no other pane stay those of a 10 000-row seed:
/// before the hold, the rows older than the newest 10 000, one chunk per
/// tmux call, addressed from the oldest row (`TmuxManager::capture_seed_head`);
/// at the cut, only the rest (`capture_seed_after`). If tmux trimmed its
/// history or the pane was resized between the two, the seams do not match
/// and the attempt is repeated in one phase: rows are never doubled or lost.
///
/// Without a control client to pause (no bridge yet) the same steps run
/// without 2–3 and the cut is only as exact as the timing: output in flight
/// around the capture can be delivered twice.
fn seed_blocking(
    tmux: &TmuxManager,
    session_id: &str,
    route: &RouteFeed,
    size: (u16, u16),
    control: Option<&ControlBridgeHandle>,
) -> SeedOutcome {
    let want = (u32::from(size.0), u32::from(size.1));
    let mut attempts = SEED_ATTEMPTS;
    let mut two_phase = true;
    let mut attempt = 0;
    while attempt < attempts {
        attempt += 1;
        let target = match tmux.seed_target(session_id) {
            Ok(Some(target)) => target,
            Ok(None) => return SeedOutcome::Missing,
            Err(error) => {
                tracing::warn!(%error, session_id, "native_term: seed lookup failed");
                return SeedOutcome::Failed;
            }
        };
        let Some(target) = settle_size(tmux, session_id, target, want) else {
            return SeedOutcome::Missing;
        };
        // History on demand: the terminal's depth (contract 8).
        let window = route.history().window();
        // A deep window's older rows, before the hold, and their rows made
        // ready for the seed there too.
        let mut head = if two_phase && !target.alternate_on {
            tmux.capture_seed_head(&target.pane_id, window, target.history_size, target.width)
                .unwrap_or_else(|error| {
                    tracing::debug!(%error, session_id, "native_term: seed head failed");
                    None
                })
        } else {
            None
        };
        let head_rows = head
            .as_mut()
            .map(|head| seed::crlf_rows(&std::mem::take(&mut head.content)));
        route.hold();
        let clients = target.control_clients.clone();
        let mut paused = None;
        let pauses_before = control.map(ControlBridgeHandle::pauses_seen);
        if !clients.is_empty() {
            match tmux.pause_control_clients(&target.pane_id, &clients) {
                Ok(()) => paused = Some(Paused::new(tmux, &target.pane_id, &clients)),
                Err(error) => {
                    // One of them went away between the lookup and here.
                    let _ = tmux.resume_control_clients(&target.pane_id, &clients);
                    tracing::debug!(%error, session_id, attempt, "native_term: pause failed");
                    if attempt < attempts {
                        continue;
                    }
                }
            }
        }
        // The cut is exact: the clients are paused and the bridge delivered
        // everything tmux sent them before the pause.
        let mut exact = false;
        if paused.is_some() {
            exact = control
                .zip(pauses_before)
                .is_some_and(|(control, since)| wait_for_pause_fence(control, since, FENCE_WAIT));
            if !exact {
                route.wait_quiet(DRAIN_QUIET, DRAIN_CAP);
            }
        }
        let mark = route.mark();
        let resume: &[String] = if paused.is_some() { &clients } else { &[] };
        // One phase captures a window in 10 000-row chunks inside the one
        // command list (tmux's memory stays bounded; the cut stays exact).
        let captured = if target.alternate_on {
            tmux.capture_seed_alternate(&target.pane_id, window, target.history_size, resume)
        } else if let Some(head) = &head {
            tmux.capture_seed_after(&target.pane_id, head, resume)
        } else {
            tmux.capture_seed_window(&target.pane_id, window, target.history_size, resume)
        };
        let seed = match captured {
            Ok(seed) => {
                // The capture's own command list continued them.
                if let Some(paused) = paused.as_mut() {
                    paused.resumed();
                }
                seed
            }
            Err(error) => {
                // `paused` resumes them as it goes out of scope.
                drop(paused);
                tracing::debug!(%error, session_id, attempt, "native_term: seed capture failed");
                if head.is_some() {
                    // The history moved between the phases: once more, in
                    // one phase, without counting against the attempts.
                    two_phase = false;
                    attempts += 1;
                    continue;
                }
                if attempt < attempts {
                    continue;
                }
                return SeedOutcome::Failed;
            }
        };
        if seed.modes.alternate_on != target.alternate_on {
            // The program switched screens between the lookup and the
            // capture, so the capture is not of the screen it was taken for.
            // The clients run again; the next attempt pauses and cuts anew
            // (the hold keeps everything since, and drops what that capture
            // covers).
            tracing::debug!(
                session_id,
                attempt,
                "native_term: screen switched during seed"
            );
            if attempt < attempts {
                continue;
            }
            return SeedOutcome::Failed;
        }
        let (bytes, outcome) = match (&seed.alternate, &head_rows) {
            (Some(frame), _) => (
                seed::build_alternate_seed(&seed.modes, &seed.content, frame),
                SeedOutcome::SeededAlternate,
            ),
            (None, Some(head_rows)) => (
                seed::build_seed_after(&seed.modes, head_rows, &seed.content),
                SeedOutcome::Seeded,
            ),
            (None, None) => (
                seed::build_seed(&seed.modes, &seed.content),
                SeedOutcome::Seeded,
            ),
        };
        // tmux's history at the cut (the lookup's, if this tmux did not say).
        let history = if seed.modes.history_size > 0 {
            seed.modes.history_size
        } else {
            target.history_size
        };
        // A session that continues an earlier one shows that history first,
        // in the same bytes: ahead of its own and of any live output — once
        // the seed reaches back to its own first row, so nothing of its own
        // is missing between the two.
        // The history rows this seed carries: from the head's first row, or
        // the window (the capture stops at tmux's oldest row).
        let carried = head.as_ref().map_or(window.min(history), |head| {
            history.saturating_sub(head.start)
        });
        let earlier = continuation(session_id).filter(|_| seed::continues_above(carried, history));
        let cols = u16::try_from(seed.modes.width).unwrap_or(size.0);
        let earlier_rows = earlier
            .as_deref()
            .map_or(0, |earlier| seed::rows_at_width(earlier, cols));
        let bytes = match earlier {
            Some(earlier) => seed::with_earlier(bytes, &earlier, seed.modes.height),
            None => bytes,
        };
        route.history().landed(carried, history, earlier_rows);
        // The history rows above the screen this seed carries.
        let rows = carried.saturating_add(earlier_rows);
        tracing::debug!(
            session_id,
            window,
            history,
            rows,
            two_phase = head.is_some(),
            bytes = bytes.len(),
            "native_term: seed captured"
        );
        // The sequence tmux's parser was in the middle of at the cut, which
        // the stream after it completes. Only after an exact cut does that
        // stream start right where the capture ends.
        let pending: &[u8] = if exact { &seed.pending } else { &[] };
        if route.finish(Some(&bytes), pending, i64::from(rows), mark) {
            tracing::warn!(session_id, "native_term: seed hold overflowed");
            return SeedOutcome::Failed;
        }
        return outcome;
    }
    SeedOutcome::Failed
}

/// Control clients paused for a pane. Unless the capture's command list
/// continued them ([`Paused::resumed`]), they are continued when this goes
/// out of scope — on an error, an early return or a panic alike — so a seed
/// can never leave a bridge silent.
struct Paused<'a> {
    tmux: &'a TmuxManager,
    pane_id: &'a str,
    clients: &'a [String],
    armed: bool,
}

impl<'a> Paused<'a> {
    fn new(tmux: &'a TmuxManager, pane_id: &'a str, clients: &'a [String]) -> Self {
        Self {
            tmux,
            pane_id,
            clients,
            armed: true,
        }
    }

    fn resumed(&mut self) {
        self.armed = false;
    }
}

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.tmux.resume_control_clients(self.pane_id, self.clients);
        }
    }
}

/// Wait for tmux's window to reach the native terminal's size (the resize
/// before the seed goes over the control client, unacknowledged), resizing
/// directly if it does not. The size wanted is the terminal's latest, read
/// on every poll: a resize the user made meanwhile is settled on, never
/// undone. Returns the target as last seen; `None` when the session went
/// away.
fn settle_size(
    tmux: &TmuxManager,
    session_id: &str,
    mut target: SeedTarget,
    mut want: (u32, u32),
) -> Option<SeedTarget> {
    for poll in 0..10 {
        if let Some((cols, rows)) = native_size(session_id) {
            want = (u32::from(cols), u32::from(rows));
        }
        if (target.width, target.height) == want {
            break;
        }
        if poll == 4 {
            let _ = tmux.resize(session_id, want.0, want.1);
        }
        std::thread::sleep(Duration::from_millis(20));
        match tmux.seed_target(session_id) {
            Ok(Some(next)) => target = next,
            Ok(None) => return None,
            // Seed at the size tmux last reported rather than give up.
            Err(_) => break,
        }
    }
    Some(target)
}

// ---------------------------------------------------------------------------
// Reboot snapshots
// ---------------------------------------------------------------------------

fn tracks() -> &'static Mutex<HashMap<String, Track>> {
    static TRACKS: OnceLock<Mutex<HashMap<String, Track>>> = OnceLock::new();
    TRACKS.get_or_init(Mutex::default)
}

/// The sessions whose reboot snapshot the backend writes: every one with a
/// live bridge, drawn by the grid or not (a parked pane's session keeps
/// printing into tmux). A session without one is dead — waiting for
/// Recover, or exited — and its stored snapshot is what Recover falls back
/// to; tmux shows a failed resume or nothing, so it is never captured over.
fn live_sessions(state: &AppHandleState) -> Vec<String> {
    state
        .terminals
        .lock()
        .map(|reg| reg.bridged_session_ids())
        .unwrap_or_default()
}

/// Whether `session_id` still has a live bridge ([`live_sessions`]); asked
/// again by the writer inside the session's owner lock.
fn bridge_is_live(session_id: &str) -> bool {
    APP.get().is_some_and(|app| {
        app.state::<AppHandleState>()
            .terminals
            .lock()
            .is_ok_and(|reg| reg.get_bridge(session_id).is_some())
    })
}

/// One tick's decision: the live sessions due for a snapshot (marked in
/// flight), each with the output instant it will cover. Tracks of sessions
/// that are no longer live go, unless a write is in flight. Whether the
/// grid draws a session does not matter: output a parked pane's session
/// produced is written like any other.
fn due_snapshots(
    table: &mut HashMap<String, Track>,
    live: &[String],
    activity: &HashMap<Arc<str>, Instant>,
    now: Instant,
) -> Vec<(String, Option<Instant>)> {
    table.retain(|session, track| track.in_flight || live.contains(session));
    let mut due = Vec::new();
    for session_id in live {
        let last = activity.get(session_id.as_str()).copied();
        let track = table.entry(session_id.clone()).or_default();
        if track.due(now, last) {
            track.in_flight = true;
            due.push((session_id.clone(), last));
        }
    }
    due
}

/// One scheduler tick: snapshot every live session that is due.
fn schedule_snapshots(app: &AppHandle) {
    let state = app.state::<AppHandleState>();
    let live = live_sessions(&state);
    let Ok(mut table) = tracks().lock() else {
        return;
    };
    if live.is_empty() && table.is_empty() {
        return;
    }
    let activity = state.session_activity.snapshot();
    for (session_id, last) in due_snapshots(&mut table, &live, &activity, Instant::now()) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let writer = app.clone();
            let id = session_id.clone();
            let result = tauri::async_runtime::spawn_blocking(move || {
                let tmux = writer.state::<AppHandleState>().tmux.clone();
                let earlier = continuation(&id);
                snapshots::write_native(&tmux, &id, earlier.as_deref(), bridge_is_live)
            })
            .await;
            match result {
                Ok(Ok(Written::Yes | Written::Unchanged | Written::NotLive)) => {}
                Ok(Ok(Written::TooLarge)) => {
                    tracing::warn!(session_id = %session_id, "native_term: snapshot over the size cap");
                }
                Ok(Err(error)) => {
                    tracing::warn!(%error, session_id = %session_id, "native_term: snapshot failed");
                }
                Err(error) => {
                    tracing::warn!(%error, session_id = %session_id, "native_term: snapshot task failed");
                }
            }
            if let Ok(mut tracks) = tracks().lock()
                && let Some(track) = tracks.get_mut(&session_id)
            {
                track.finished(last);
            }
        });
    }
}

/// Write the snapshot of every live session with output it does not cover
/// yet (or a write in flight), concurrently, and wait for all of them. The
/// quit flush (`commands::lifecycle`) runs this beside the frontend's own
/// flush and bounds it by the same timeout.
pub(crate) async fn flush_snapshots(state: &AppHandleState) {
    let live = live_sessions(state);
    if live.is_empty() {
        return;
    }
    let activity = state.session_activity.snapshot();
    let pending = {
        let Ok(mut tracks) = tracks().lock() else {
            return;
        };
        flush_due(&mut tracks, live, &activity)
    };
    if pending.is_empty() {
        return;
    }
    let mut writes = tokio::task::JoinSet::new();
    for (session_id, last) in pending {
        let tmux = state.tmux.clone();
        writes.spawn_blocking(move || {
            let earlier = continuation(&session_id);
            let result =
                snapshots::write_native(&tmux, &session_id, earlier.as_deref(), bridge_is_live);
            (session_id, last, result)
        });
    }
    while let Some(joined) = writes.join_next().await {
        let Ok((session_id, last, result)) = joined else {
            continue;
        };
        if let Err(error) = result {
            tracing::warn!(%error, session_id = %session_id, "quit-flush: native snapshot failed");
        }
        if let Ok(mut tracks) = tracks().lock()
            && let Some(track) = tracks.get_mut(&session_id)
        {
            track.finished(last);
        }
    }
    tracing::info!("quit-flush: native snapshots written");
}

/// What the quit flush writes: every live session (one with a bridge)
/// whose output its last snapshot does not cover yet, or with a write in
/// flight (it may have started before the newest output), each with the
/// output instant it covers. A session without a bridge is dead and its
/// stored snapshot is what Recover falls back to: never captured over.
fn flush_due(
    tracks: &mut HashMap<String, Track>,
    live: Vec<String>,
    activity: &HashMap<Arc<str>, Instant>,
) -> Vec<(String, Option<Instant>)> {
    live.into_iter()
        .filter_map(|s| {
            let last = activity.get(s.as_str()).copied();
            let track = tracks.entry(s.clone()).or_default();
            (track.in_flight || track.is_dirty(last)).then_some((s, last))
        })
        .collect()
}

/// Start the backend's share of every terminal at app setup (main thread),
/// before any session is attached: load the library here, so it is never
/// first loaded from a worker thread (`terminal_spawn` asks for it too) and
/// a failure is logged at launch; then, whether or not it loaded, the
/// reboot snapshot scheduler (every live session) and the listener that
/// shows a stored snapshot when a routed session dies into a recoverable
/// ghost. Once per process.
pub(crate) fn start(app: &AppHandle) {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    let _ = APP.set(app.clone());
    let _ = library();
    let scheduler = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(snapshots::SNAPSHOT_TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            schedule_snapshots(&scheduler);
        }
    });
    // `terminal-session-upserted` with `dead` + `recoverable_after_reboot`
    // is emitted for a session whose tmux pane is gone and whose
    // conversation is waiting for Recover: at boot after a reboot
    // (rehydrate's recover job) and after a resume that failed (reattach's
    // recoverable teardown). Its terminal shows the stored snapshot then.
    let listener = app.clone();
    let _ = app.listen_any("terminal-session-upserted", move |event| {
        if let Some(session_id) = recoverable_ghost(event.payload())
            && is_attached(&session_id)
        {
            request_job(&listener, &session_id, Job::Replay);
        }
    });
}

/// The session id of a `terminal-session-upserted` payload describing a dead,
/// recoverable session.
fn recoverable_ghost(payload: &str) -> Option<String> {
    let item = serde_json::from_str::<serde_json::Value>(payload).ok()?;
    let flag = |key: &str| item.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    if !(flag("dead") && flag("recoverable_after_reboot")) {
        return None;
    }
    item.get("session_id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// Whether the native library is loaded, and if not, why (contract 9). The
/// frontend asks once at startup and shows its "reinstall raum" screen
/// instead of the grid when `loaded` is false.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct NativeGridStatus {
    loaded: bool,
    /// One sentence for the user when `loaded` is false; `null` otherwise.
    reason: Option<String>,
}

impl NativeGridStatus {
    fn of(library: Result<&Library, &str>) -> Self {
        match library {
            Ok(_) => Self {
                loaded: true,
                reason: None,
            },
            Err(reason) => Self {
                loaded: false,
                reason: Some(reason.to_string()),
            },
        }
    }
}

/// Whether the native library loaded (at app setup, see [`start`]; cached
/// for the process), and if not, why (contract 9).
#[tauri::command]
pub fn native_grid_status() -> NativeGridStatus {
    NativeGridStatus::of(library())
}

/// Replace the grid's state with `snapshot` (contract 1 in `native/PLAN.md`),
/// creating the grid over this window on first use, and route the output of
/// every session the snapshot marks `nativeBody` to it.
#[tauri::command]
pub fn native_grid_apply(window: WebviewWindow, snapshot: serde_json::Value) -> Result<(), String> {
    let grid = require_library()?;
    let json = CString::new(snapshot.to_string()).map_err(|e| e.to_string())?;
    let wanted = native_body_sessions(&snapshot);
    report_terminal_colors(&window, &snapshot);

    let created = grid_state().lock().map_err(|e| e.to_string())?.created;
    if !created {
        let ns_window = window.ns_window().map_err(|e| e.to_string())?;
        // SAFETY: `ns_window` is the live NSWindow of this webview window and
        // the callback is an `extern "C"` function with static lifetime.
        // No lock is held: the library may call back synchronously.
        unsafe { (grid.create)(ns_window, on_grid_event) };
        grid_state().lock().map_err(|e| e.to_string())?.created = true;
        tracing::info!("native_term: grid created");
    }

    // Routes change before the grid sees the snapshot: output for a session
    // leaving the grid (closed, parked) stops before its terminal is
    // destroyed, and output for a new one (or one coming back from parking)
    // is queued behind this (main-thread) call, so it lands on a terminal
    // that exists.
    {
        let mut state = grid_state().lock().map_err(|e| e.to_string())?;
        reconcile_routes(&mut state, &wanted);
    }
    // SAFETY: a NUL-terminated string valid for the call; parsed before
    // return. No lock is held: the library may call back synchronously.
    unsafe { (grid.apply)(json.as_ptr()) };
    Ok(())
}

/// Tell tmux the colours the terminals paint (`theme.terminal` of the
/// snapshot), so a program asking for the default colours (OSC 10/11) learns
/// the theme's instead of black ([`raum_tmux::TmuxManager::set_default_colors`]).
/// Most snapshots carry the same colours: only a change costs a tmux call,
/// and that runs off the main thread.
fn report_terminal_colors(window: &WebviewWindow, snapshot: &serde_json::Value) {
    let terminal = &snapshot["theme"]["terminal"];
    let (Some(foreground), Some(background)) = (
        terminal["foreground"].as_str(),
        terminal["background"].as_str(),
    ) else {
        return;
    };
    let tmux = window.state::<AppHandleState>().tmux.clone();
    if tmux.set_default_colors(foreground, background) {
        tauri::async_runtime::spawn_blocking(move || tmux.apply_default_colors());
    }
}

/// Replace the web overlays over the grid, in CSS pixels from the top-left of
/// the snapshot's `bounds`. `holes`: flat `[x, y, width, height, top_left,
/// top_right, bottom_right, bottom_left, id, ...]`, nine numbers per opaque
/// overlay (cut out, its corners rounded by those radii; an `id` that comes
/// or goes fades the terminals out of its place or back in). `veils`: flat
/// `[x, y, width, height, r, g, b, a, fades, ...]`, nine numbers per
/// translucent overlay (drawn as a tint; `fades` 1: the tint fades in and out
/// with the overlay, 0: at once). Both pass clicks through.
#[tauri::command]
pub fn native_grid_set_overlays(holes: Vec<f64>, veils: Vec<f64>) {
    let Ok(grid) = library() else { return };
    if !grid_state().lock().is_ok_and(|state| state.created) {
        return;
    }
    let (Ok(hole_count), Ok(veil_count)) = (
        isize::try_from(holes.len() / 9),
        isize::try_from(veils.len() / 9),
    ) else {
        return;
    };
    // SAFETY: each slice holds at least `count` complete entries for the
    // duration of the call; the library copies them before returning.
    unsafe {
        (grid.set_overlays)(holes.as_ptr(), hole_count, veils.as_ptr(), veil_count);
    }
}

/// Tear the grid down and release every route: output is dropped until the
/// next [`native_grid_apply`] routes it again (and seeds the new terminals).
#[tauri::command]
pub fn native_grid_destroy() {
    let Ok(grid) = library() else { return };
    let created = {
        let Ok(mut state) = grid_state().lock() else {
            return;
        };
        reconcile_routes(&mut state, &HashSet::new());
        std::mem::take(&mut state.created)
    };
    if created {
        // SAFETY: no arguments; no lock is held.
        unsafe { (grid.destroy)() };
        tracing::info!("native_term: grid destroyed");
    }
}

/// What [`native_grid_perform`] accepts: contract 7's six, the keyboard
/// hand-off shell-native added to it (`focus`: that terminal becomes first
/// responder if shown; `blur`: a grid terminal that is first responder gives
/// it back to the webview), `rename`: the tab showing the session opens
/// the native in-place label editor (contract 9, Swift), and
/// `reference-copied`: a tip flashes under the link button of the pane
/// showing the session, confirming its copied session reference.
const PERFORM_ACTIONS: [&str; 10] = [
    "copy",
    "paste",
    "select-all",
    "clear",
    "scroll-to-bottom",
    "scroll-to-top",
    "focus",
    "blur",
    "rename",
    "reference-copied",
];

/// `direction` of [`native_grid_search`] as the C ABI takes it.
fn search_direction(direction: i64) -> Result<c_int, String> {
    match direction {
        -1 => Ok(-1),
        0 => Ok(0),
        1 => Ok(1),
        _ => Err(format!(
            "invalid: direction must be -1 (previous), 0 (new search) or 1 (next), not {direction}"
        )),
    }
}

fn perform_action(action: &str) -> Result<CString, String> {
    if !PERFORM_ACTIONS.contains(&action) {
        return Err(format!(
            "invalid: unknown action {action:?} (one of {})",
            PERFORM_ACTIONS.join(", ")
        ));
    }
    CString::new(action).map_err(|_| "invalid: action contains NUL".to_string())
}

/// The library, once the grid exists (contract 7's commands need both).
fn created_grid() -> Result<&'static Library, String> {
    let lib = require_library()?;
    if !grid_state().lock().is_ok_and(|state| state.created) {
        return Err("unavailable: the native grid has not been created".to_string());
    }
    Ok(lib)
}

/// The terminal name of a session the grid draws. Anything else has no
/// native terminal to search or act on — and no answer would ever come.
fn native_terminal(session_id: &str) -> Result<CString, String> {
    if session_id.is_empty() {
        return Err("invalid: empty session id".to_string());
    }
    if !is_attached(session_id) {
        return Err(format!(
            "not-native: session {session_id} is not drawn by the native grid"
        ));
    }
    CString::new(session_id).map_err(|_| "invalid: session id contains NUL".to_string())
}

/// Search inside one native terminal (contract 7, `raum_grid_search`).
/// `query` absent or empty clears the search. `direction`: 0 starts a new
/// search at the newest match, 1 goes to the next (older) match, -1 to the
/// previous (newer) one. The answer comes back as a `search-result`
/// `native-grid:event`. Errors start with `invalid:`, `unavailable:` (no
/// library, or no grid yet) or `not-native:`.
#[tauri::command]
pub fn native_grid_search(
    session_id: String,
    query: Option<String>,
    direction: i64,
) -> Result<(), String> {
    let direction = search_direction(direction)?;
    let query = CString::new(query.unwrap_or_default())
        .map_err(|_| "invalid: query contains NUL".to_string())?;
    let lib = created_grid()?;
    let name = native_terminal(&session_id)?;
    // SAFETY: both strings are NUL-terminated and valid for the call; the
    // library copies them before returning (it hops to the main thread).
    unsafe { (lib.search)(name.as_ptr(), query.as_ptr(), direction) };
    Ok(())
}

/// Run `action` on one native terminal (contract 7, `raum_grid_perform`):
/// `copy`, `paste`, `select-all`, `clear`, `scroll-to-bottom`,
/// `scroll-to-top`, `focus`, `blur`, `rename` or `reference-copied`. Errors as
/// [`native_grid_search`]'s.
#[tauri::command]
pub fn native_grid_perform(session_id: String, action: String) -> Result<(), String> {
    let action = perform_action(&action)?;
    let lib = created_grid()?;
    let name = native_terminal(&session_id)?;
    // SAFETY: as in `native_grid_search`.
    unsafe { (lib.perform)(name.as_ptr(), action.as_ptr()) };
    Ok(())
}

/// The natively drawn sessions whose typed input the web wants to see
/// (broadcast mode), replacing the previous set; empty turns it off. For
/// those sessions every `input` the grid reports is, after it is written to
/// the session, also emitted as an `input` `native-grid:event` (`sessionId`,
/// `base64`). Everyone else's input stays in Rust.
#[tauri::command]
pub fn native_grid_set_input_mirror(session_ids: Vec<String>) {
    input::set_mirrored(session_ids);
}

/// `session_id` continues `from_session_id`: a shell respawned under a new
/// id after a reboot (its tmux session is gone). The old session's stored
/// snapshot is shown in the new session's native terminal above its own
/// history — once per terminal, inside its seed, so ahead of the seed's
/// rows and of any live output — and carried in the new session's reboot
/// snapshots, so it also survives the next reboot. It is copied to the new
/// session's snapshot at once (when that has none), so deleting the old
/// session's file loses nothing.
///
/// Call it after the new session is spawned and before a snapshot marks it
/// `nativeBody` (await it before the pane takes the new session id): the
/// terminal's first seed then carries it. Arriving later, it is not forced
/// onto a terminal that already shows this run's output; later seeds (a
/// bridge rebuild, un-parking) and the snapshots carry it. Resolves `true`
/// when there was a snapshot to continue, `false` when there was none or it
/// was unreadable (a no-op; nothing to show the user).
#[tauri::command]
pub async fn native_grid_replay_snapshot(
    session_id: String,
    from_session_id: String,
) -> Result<bool, String> {
    if session_id.is_empty() || from_session_id.is_empty() || session_id == from_session_id {
        return Err("invalid: two different, non-empty session ids are needed".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        register_continuation(&session_id, &from_session_id)
    })
    .await
    .map_err(|e| format!("native_grid_replay_snapshot join: {e}"))
}

/// Standard or URL-safe base64, padding optional. `None` on a stray byte.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 3);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\r' | b'\n' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits).to_le_bytes()[0]);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resize is only final once the size it applied is still the latest
    /// one the terminal reported.
    #[test]
    fn a_resize_overtaken_by_a_newer_size_is_not_settled() {
        assert!(resize_settled((100, 40), Some((100, 40))));
        assert!(!resize_settled((120, 40), Some((100, 40))));
        // The session left the grid: nothing newer to follow.
        assert!(resize_settled((120, 40), None));
    }

    fn set(sessions: &[&str]) -> HashSet<String> {
        sessions.iter().map(ToString::to_string).collect()
    }

    fn routed_name(route: u64) -> Option<Vec<u8>> {
        grid_feeds()
            .read()
            .expect("feeds")
            .get(&route)
            .map(|feed| feed.name.as_bytes().to_vec())
    }

    #[test]
    fn decodes_base64() {
        assert_eq!(decode_base64("aGVsbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(decode_base64("aGVsbG8").as_deref(), Some(&b"hello"[..]));
        assert_eq!(decode_base64("").as_deref(), Some(&b""[..]));
        assert_eq!(decode_base64("Gw==").as_deref(), Some(&[0x1b][..]));
        assert_eq!(decode_base64("/+8=").as_deref(), Some(&[0xff, 0xef][..]));
        assert_eq!(decode_base64("_-8").as_deref(), Some(&[0xff, 0xef][..]));
        assert_eq!(
            decode_base64("4pyTIMOgIGxhIG1vZGU=").as_deref(),
            Some("✓ à la mode".as_bytes())
        );
        assert_eq!(decode_base64("a*b"), None);
    }

    #[test]
    fn finds_native_body_sessions() {
        let snapshot = serde_json::json!({
            "generation": 1,
            "panes": [
                {
                    "id": "cell-1",
                    "tabs": [
                        { "id": "t1", "sessionId": "raum-a", "nativeBody": true },
                        { "id": "t2", "sessionId": "raum-b", "nativeBody": false },
                        { "id": "t3", "sessionId": null, "nativeBody": true },
                        { "id": "t4", "sessionId": "", "nativeBody": true },
                    ],
                },
                { "id": "cell-2", "tabs": [{ "id": "t5", "sessionId": "raum-c", "nativeBody": true }] },
                { "id": "cell-3" },
            ],
        });
        let sessions = native_body_sessions(&snapshot);
        let mut sorted: Vec<_> = sessions.into_iter().collect();
        sorted.sort();
        assert_eq!(sorted, vec!["raum-a".to_string(), "raum-c".to_string()]);
        assert!(native_body_sessions(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn routes_and_releases_sessions() {
        let mut grid = GridState::default();
        claim_route(&mut grid, "raum-route-test");
        let route = *grid.routes.get("raum-route-test").expect("claimed");
        assert_ne!(route, 0);
        assert!(is_attached("raum-route-test"));
        assert_eq!(slot_arc("raum-route-test").load(Ordering::Relaxed), route);
        assert!(grid.awaiting_first_size.contains("raum-route-test"));
        assert_eq!(routed_name(route).as_deref(), Some(&b"raum-route-test"[..]));

        release_route(&mut grid, "raum-route-test");
        assert!(!is_attached("raum-route-test"));
        assert_eq!(slot_arc("raum-route-test").load(Ordering::Relaxed), 0);
        assert!(grid.routes.is_empty());
        assert!(routed_name(route).is_none());
    }

    #[test]
    fn claiming_drops_a_stale_route_left_in_the_slot() {
        let slot = slot_arc("raum-route-stale");
        let stale = NEXT_ROUTE.fetch_add(1, Ordering::Relaxed);
        grid_feeds().write().expect("feeds").insert(
            stale,
            Arc::new(RouteFeed::new(
                stale,
                CString::new("raum-route-stale").expect("name"),
            )),
        );
        slot.store(stale, Ordering::Relaxed);

        let mut grid = GridState::default();
        claim_route(&mut grid, "raum-route-stale");
        let route = *grid.routes.get("raum-route-stale").expect("claimed");
        assert_ne!(route, stale);
        assert_eq!(slot.load(Ordering::Relaxed), route);
        assert!(routed_name(stale).is_none());
        release_route(&mut grid, "raum-route-stale");
    }

    /// Parking: a snapshot marks a session `nativeBody: false` (its pane was
    /// hidden long enough), then `true` again when the pane is shown.
    #[test]
    fn parking_releases_a_session_and_showing_it_routes_it_back_blank() {
        let mut grid = GridState::default();
        reconcile_routes(&mut grid, &set(&["raum-park-a", "raum-park-b"]));
        let a = grid.routes["raum-park-a"];
        let b = grid.routes["raum-park-b"];
        assert!(record_size(&mut grid, "raum-park-a", 120, 40));
        assert!(record_size(&mut grid, "raum-park-b", 100, 30));
        // Only the first report is the blank terminal's.
        assert!(!record_size(&mut grid, "raum-park-b", 101, 30));

        // Parked: its output and size leave the grid at once.
        reconcile_routes(&mut grid, &set(&["raum-park-a"]));
        assert!(!is_attached("raum-park-b"));
        assert!(routed_name(b).is_none());
        assert!(!grid.sizes.contains_key("raum-park-b"));
        // A late size report of the destroyed terminal is not a first size.
        assert!(!record_size(&mut grid, "raum-park-b", 100, 30));
        assert!(!grid.sizes.contains_key("raum-park-b"));
        // The other session is untouched.
        assert_eq!(grid.routes["raum-park-a"], a);
        assert_eq!(grid.sizes["raum-park-a"], (120, 40));

        // Shown again: routed under a new route, and the recreated terminal's
        // first size report seeds it.
        reconcile_routes(&mut grid, &set(&["raum-park-a", "raum-park-b"]));
        let b_again = grid.routes["raum-park-b"];
        assert_ne!(b_again, b);
        assert!(is_attached("raum-park-b"));
        assert_eq!(routed_name(b_again).as_deref(), Some(&b"raum-park-b"[..]));
        assert!(record_size(&mut grid, "raum-park-b", 100, 30));
        assert_eq!(grid.routes["raum-park-a"], a);

        // Grid torn down: every route is released.
        reconcile_routes(&mut grid, &HashSet::new());
        assert!(!is_attached("raum-park-a"));
        assert!(!is_attached("raum-park-b"));
        assert!(grid.routes.is_empty() && grid.sizes.is_empty());
        assert!(grid.awaiting_first_size.is_empty());
    }

    /// A route that was released (or replaced) while a seed ran drops the
    /// seed and everything it held instead of feeding a terminal that is gone
    /// — or, worse, the session's next terminal.
    #[test]
    fn a_released_route_drops_its_hold() {
        let mut grid = GridState::default();
        claim_route(&mut grid, "raum-seed-released");
        let route = grid.routes["raum-seed-released"];
        let feed = grid_feeds()
            .read()
            .expect("feeds")
            .get(&route)
            .cloned()
            .expect("feed");
        feed.hold();
        assert!(feed.is_current());
        release_route(&mut grid, "raum-seed-released");
        assert!(!feed.is_current());
        assert!(!feed.finish(Some(b"seed"), &[], 0, 0));
        assert!(!feed.gate().is_holding());
    }

    fn event(json: &str) -> serde_json::Value {
        serde_json::from_str(json).expect("event json")
    }

    /// Contract 7's events, the extended `context-menu`, and types this
    /// build has never heard of all reach the web unchanged: Rust only takes
    /// `input` and `resize` for itself.
    #[test]
    fn every_other_grid_event_is_forwarded_with_all_its_fields() {
        for json in [
            r#"{"type":"search-result","sessionId":"raum-a","total":12,"index":-1}"#,
            r#"{"type":"search-result","sessionId":"raum-a","total":3,"index":0,"query":"ü x"}"#,
            r#"{"type":"output-activity","sessionId":"raum-a"}"#,
            r#"{"attempt":1,"detail":"OutOfMemory","reason":"out-of-memory","retryInMs":500,"sessionId":"raum-a","state":"failed","type":"terminal-surface"}"#,
            r#"{"attempt":6,"detail":null,"reason":"unknown","retryInMs":15000,"sessionId":"raum-a","state":"failed","type":"terminal-surface"}"#,
            r#"{"attempt":2,"detail":null,"reason":"display-asleep","retryInMs":1000,"sessionId":"raum-a","state":"failed","type":"terminal-surface"}"#,
            r#"{"sessionId":"raum-a","state":"ready","type":"terminal-surface"}"#,
            r#"{"type":"scroll-state","sessionId":"raum-a","scrolledUp":true}"#,
            r#"{"type":"file-drop","pane":"cell-1","tab":"t1","paths":["/tmp/a b.png","/tmp/ü"]}"#,
            r#"{"type":"context-menu","pane":"cell-1","tab":"t1","x":10.5,"y":20,"area":"body","hasSelection":true,"link":null}"#,
            r#"{"type":"context-menu","pane":"cell-1","tab":"t1","x":1,"y":2,"area":"header"}"#,
            r#"{"type":"focus","pane":"cell-1","tab":"t1"}"#,
            r#"{"type":"from-a-later-wave","sessionId":"raum-a","nested":{"list":[1,"two",null]}}"#,
            // Not addressed to a session, so not Rust's to handle.
            r#"{"type":"input","base64":"aGk="}"#,
        ] {
            let parsed = event(json);
            assert_eq!(
                classify_grid_event(&parsed),
                GridEventAction::Forward,
                "{json}"
            );
            // The emitted payload is the parsed event itself: re-serialized,
            // it is the library's JSON, nulls and nesting included.
            let wire = serde_json::to_string(&parsed).expect("serialize");
            assert_eq!(event(&wire), event(json), "{json}");
        }
        let menu = event(
            r#"{"type":"context-menu","pane":"p","tab":"t","x":1,"y":2,"area":"body","hasSelection":false,"link":null}"#,
        );
        assert!(menu.get("link").is_some_and(serde_json::Value::is_null));
    }

    #[test]
    fn input_and_resize_are_handled_in_rust() {
        assert_eq!(
            classify_grid_event(&event(
                r#"{"type":"input","sessionId":"raum-a","base64":"aGk="}"#
            )),
            GridEventAction::Input {
                session_id: "raum-a".into(),
                data: b"hi".to_vec()
            }
        );
        assert_eq!(
            classify_grid_event(&event(
                r#"{"type":"resize","sessionId":"raum-a","cols":120,"rows":40}"#
            )),
            GridEventAction::Resize {
                session_id: "raum-a".into(),
                cols: 120,
                rows: 40
            }
        );
        for json in [
            r#"{"type":"input","sessionId":"raum-a","base64":""}"#,
            r#"{"type":"input","sessionId":"raum-a","base64":"*"}"#,
            r#"{"type":"resize","sessionId":"raum-a","cols":0,"rows":40}"#,
            r#"{"type":"resize","sessionId":"raum-a","cols":70000,"rows":40}"#,
        ] {
            assert_eq!(
                classify_grid_event(&event(json)),
                GridEventAction::Ignore,
                "{json}"
            );
        }
    }

    /// `history-request` and `history-release` are Rust's (contract 8):
    /// never forwarded, with or without their counts, and dropped when
    /// unusable.
    #[test]
    fn history_events_are_handled_in_rust() {
        let request = |rows, max_rows| GridEventAction::HistoryRequest {
            session_id: "raum-a".into(),
            deeper: seed::Deeper { rows, max_rows },
        };
        assert_eq!(
            classify_grid_event(&event(r#"{"type":"history-request","sessionId":"raum-a"}"#)),
            request(None, None)
        );
        assert_eq!(
            classify_grid_event(&event(
                r#"{"type":"history-request","sessionId":"raum-a","rows":31000,"maxRows":94000}"#
            )),
            request(Some(31_000), Some(94_000))
        );
        assert_eq!(
            classify_grid_event(&event(
                r#"{"type":"history-request","sessionId":"raum-a","rows":99999999999}"#
            )),
            request(Some(u32::MAX), None)
        );
        // A bad count is no count.
        assert_eq!(
            classify_grid_event(&event(
                r#"{"type":"history-request","sessionId":"raum-a","rows":-4,"maxRows":"x"}"#
            )),
            request(None, None)
        );
        assert_eq!(
            classify_grid_event(&event(r#"{"type":"history-release","sessionId":"raum-a"}"#)),
            GridEventAction::HistoryRelease {
                session_id: "raum-a".into()
            }
        );
        for json in [
            r#"{"type":"history-request"}"#,
            r#"{"type":"history-request","sessionId":""}"#,
            r#"{"type":"history-request","sessionId":7}"#,
            r#"{"type":"history-release"}"#,
            r#"{"type":"history-release","sessionId":""}"#,
        ] {
            assert_eq!(
                classify_grid_event(&event(json)),
                GridEventAction::Ignore,
                "{json}"
            );
        }
    }

    fn request(rows: u32, max_rows: u32) -> seed::Deeper {
        seed::Deeper {
            rows: Some(rows),
            max_rows: Some(max_rows),
        }
    }

    fn route_of(session: &str) -> Arc<RouteFeed> {
        let route = grid_state().lock().expect("grid").routes[session];
        grid_feeds().read().expect("feeds")[&route].clone()
    }

    /// The depth belongs to the terminal's route: a recreated terminal
    /// (parked and shown again, the grid rebuilt) starts at 10 000 rows and
    /// with no seed landed; forgetting the session drops it.
    #[test]
    fn a_recreated_terminal_starts_at_the_first_depth() {
        let id = "raum-history-reset";
        claim(id);
        let first = route_of(id);
        first.history().landed(seed::SEED_HISTORY_LINES, 80_000, 0);
        assert_eq!(
            first
                .history()
                .deepen(80_000, request(10_000, 90_000), false),
            Some(20_000)
        );
        assert_eq!(first.history().window(), 20_000);

        // Parked, then shown again.
        release(id);
        claim(id);
        let second = route_of(id);
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(*second.history(), seed::History::default());
        assert_eq!(second.history().window(), seed::SEED_HISTORY_LINES);
        // No seed has landed in the new terminal: a request does nothing.
        assert_eq!(
            second
                .history()
                .deepen(80_000, request(10_000, 90_000), false),
            None
        );

        forget_session(id);
        assert!(!grid_state().lock().expect("grid").routes.contains_key(id));
        assert!(!second.is_current());
    }

    /// `history-release` returns a deep terminal to the first depth; one
    /// that was never deep needs no re-seed, and a session not drawn
    /// natively has nothing to release.
    #[test]
    fn a_history_release_returns_a_deep_terminal_to_the_first_depth() {
        let id = "raum-history-release";
        assert!(!release_history(id));
        claim(id);
        let route = route_of(id);
        route.history().landed(seed::SEED_HISTORY_LINES, 50_000, 0);
        assert!(!release_history(id), "not deep");
        assert!(
            route
                .history()
                .deepen(50_000, request(10_000, 90_000), false)
                .is_some()
        );
        route.history().landed(20_000, 50_000, 0);
        assert!(release_history(id));
        assert_eq!(route.history().window(), seed::SEED_HISTORY_LINES);
        forget_session(id);
    }

    /// A new terminal's first size is its surface's default, replaced by the
    /// real one ~30 ms later: its first seed sizes tmux to the real one. A
    /// size that holds is taken after the settle time; one that keeps
    /// changing, at the cap.
    #[tokio::test]
    async fn a_new_terminal_s_first_seed_waits_for_its_real_size() {
        let id = "raum-size-settle";
        claim(id);
        assert!(record_size(
            &mut grid_state().lock().expect("grid"),
            id,
            47,
            16
        ));
        let reporter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            record_size(&mut grid_state().lock().expect("grid"), id, 132, 41);
        });
        let started = Instant::now();
        assert_eq!(settled_size(id, (47, 16)).await, (132, 41));
        assert!(started.elapsed() >= SIZE_SETTLE);
        reporter.await.expect("reporter");

        let started = Instant::now();
        assert_eq!(settled_size(id, (132, 41)).await, (132, 41));
        assert!(started.elapsed() < SIZE_SETTLE_CAP);

        // A bridge for the terminal waits the same way (its route has had
        // no seed yet).
        record_size(&mut grid_state().lock().expect("grid"), id, 47, 16);
        let reporter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            record_size(&mut grid_state().lock().expect("grid"), id, 120, 40);
        });
        assert_eq!(
            bridge_size_soon(id, Duration::from_millis(250)).await,
            Some((120, 40))
        );
        reporter.await.expect("reporter");

        let churn = tokio::spawn(async move {
            for cols in 0..40 {
                record_size(&mut grid_state().lock().expect("grid"), id, 80 + cols, 24);
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        });

        let started = Instant::now();
        let _ = settled_size(id, (80, 24)).await;
        let waited = started.elapsed();
        assert!(
            waited >= SIZE_SETTLE_CAP && waited < SIZE_SETTLE_CAP + Duration::from_millis(100),
            "{waited:?}"
        );
        churn.abort();
        forget_session(id);
    }

    /// The post-seed resize runs after every seed with a bridge and a tmux
    /// session, whether or not the terminal's size seems to have changed.
    #[test]
    fn the_locked_post_seed_resize_always_runs() {
        for outcome in [
            SeedOutcome::Seeded,
            SeedOutcome::SeededAlternate,
            SeedOutcome::Failed,
        ] {
            assert!(post_seed_resize(true, outcome), "{outcome:?}");
            assert!(!post_seed_resize(false, outcome), "{outcome:?}");
        }
        assert!(!post_seed_resize(true, SeedOutcome::Missing));
    }

    /// The quit flush writes live sessions with uncovered output or a write
    /// in flight; a dead one (no bridge) is not among the live ones at all,
    /// so its snapshot — what Recover uses — is never captured over.
    #[test]
    fn the_quit_flush_writes_live_sessions_with_uncovered_output() {
        let t0 = Instant::now();
        let mut tracks = HashMap::new();
        tracks.insert(
            "in-flight".to_string(),
            Track {
                in_flight: true,
                ..Track::default()
            },
        );
        tracks.insert(
            "covered".to_string(),
            Track {
                covered: Some(t0),
                ..Track::default()
            },
        );
        let live: Vec<String> = ["dirty", "in-flight", "covered", "quiet"]
            .into_iter()
            .map(String::from)
            .collect();
        let activity: HashMap<Arc<str>, Instant> = [
            (Arc::from("dirty"), t0),
            (Arc::from("covered"), t0),
            (Arc::from("dead"), t0),
        ]
        .into_iter()
        .collect();
        let mut due = flush_due(&mut tracks, live, &activity);
        due.sort();
        assert_eq!(
            due,
            vec![
                ("dirty".to_string(), Some(t0)),
                ("in-flight".to_string(), None)
            ]
        );
    }

    fn tmux_available() -> bool {
        std::process::Command::new("tmux")
            .arg("-V")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// A tmux server of its own (never `raum` or `raum-dev`), killed however
    /// the test ends.
    struct Server(TmuxManager);

    impl Server {
        fn start(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(TmuxManager::with_socket(format!(
                "raum-native-term-test-{name}-{}-{nanos}",
                std::process::id()
            )))
        }

        fn run(&self, id: &str, program: &str, size: (u32, u32)) {
            self.0
                .new_session(id, Path::new("/tmp"), Some("placeholder"), Some(size))
                .expect("new-session");
            self.0.respawn_with(id, program).expect("respawn-pane");
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.0.kill_server();
        }
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn ticks(bytes: &[u8]) -> Vec<u64> {
        String::from_utf8_lossy(bytes)
            .split("tick")
            .skip(1)
            .filter_map(|rest| {
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().ok()
            })
            .collect()
    }

    /// The lines of a seed and of the live output after it (up to its last
    /// line break), as the terminal shows them: the seed without its escape
    /// sequences (the reset in front, the resets a chunked capture puts at
    /// its seams, the modes and cursor behind), then the output, without
    /// CRs, from the first `tick` line on. tmux's cut can fall inside a
    /// line, its start on the seed's last row and its rest opening the
    /// output, and a chunk of output can end inside one too, so neither side
    /// can be read on its own.
    fn lines_across_the_seed(seed: &[u8], after: &[u8]) -> Vec<String> {
        let mut text = Vec::with_capacity(seed.len() + after.len());
        let mut bytes = seed.iter().copied();
        while let Some(b) = bytes.next() {
            if b != 0x1b {
                text.push(b);
                continue;
            }
            match bytes.next() {
                // A CSI runs to its final byte.
                Some(b'[') => {
                    bytes.find(|b| (0x40..=0x7e).contains(b));
                }
                // An OSC (a capture closes its hyperlink: `ESC ] 8 ; ; ST`)
                // runs to BEL or ST.
                Some(b']') => {
                    let mut escaped = false;
                    bytes.find(|&b| {
                        let end = b == 0x07 || (escaped && b == b'\\');
                        escaped = b == 0x1b;
                        end
                    });
                }
                // Any other escape is one byte.
                _ => {}
            }
        }
        let whole = after.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        text.extend_from_slice(&after[..whole]);
        String::from_utf8_lossy(&text)
            .split_terminator('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
            .skip_while(|line| !line.starts_with("tick"))
            .collect()
    }

    /// Whether `lines` are `tick<N>`, `tick<N+1>`, … byte for byte, from the
    /// first one's N: an exact cut reads so, and a line lost or sent twice,
    /// or a split line's start sent again, does not. The error names the
    /// first line out of place.
    fn consecutive(lines: &[String]) -> Result<(), String> {
        let first: u64 = lines
            .first()
            .and_then(|line| line.strip_prefix("tick")?.parse().ok())
            .ok_or_else(|| format!("no tick to start from: {:?}", lines.first()))?;
        for (n, line) in (first..).zip(lines) {
            let want = format!("tick{n}");
            if *line != want {
                return Err(format!("{line:?} where {want:?} belongs"));
            }
        }
        Ok(())
    }

    /// The seam check on a seed built as `seed_blocking` builds one: taken
    /// in two phases (a chunk seam's resets inside it, the modes and cursor
    /// behind it), cut inside the word of its last line. With the output
    /// that completes the line it reads as the lines it holds; with a line
    /// lost, a split line's start sent again, or a line sent twice, not.
    #[test]
    fn reading_across_a_seed_joins_a_split_line_and_catches_an_inexact_cut() {
        let modes = raum_tmux::manager::PaneModes {
            cursor_x: 1,
            cursor_y: 1,
            width: 20,
            height: 2,
            ..raum_tmux::manager::PaneModes::default()
        };
        let head = seed::crlf_rows(b"tick6\x1b[0m\x1b]8;;\x1b\\\ntick7\n");
        let built = seed::build_seed_after(&modes, &head, b"tick8\nt\n");
        let read = |after: &[u8]| consecutive(&lines_across_the_seed(&built, after));
        assert_eq!(read(b"ick9\r\ntick10\r\ntick1"), Ok(()));
        assert!(read(b"ick10\r\ntick11\r\n").is_err(), "a line lost");
        assert!(
            read(b"tick9\r\ntick10\r\n").is_err(),
            "a split line's start again"
        );
        assert!(
            read(b"ick9\r\ntick9\r\ntick10\r\n").is_err(),
            "a line twice"
        );
    }

    /// The live output among what reached the library, as one stream.
    fn output_bytes(seen: &[fed::Fed]) -> Vec<u8> {
        seen.iter()
            .filter_map(|f| match f {
                fed::Fed::Bytes(b) => Some(b.as_slice()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .concat()
    }

    /// The seed as Rust runs it (`seed_blocking`: lookup, settle, pause,
    /// the `%pause` fence, mark, capture + continue, finish) against a real
    /// tmux and its control bridge, the bridge's chunks delivered through
    /// the route as in the app. What reaches the library, in order: live
    /// output, then begin (with the rows the seed carries), the whole seed
    /// in one feed, end, then live output again — resuming exactly after
    /// the seed's last line, three times in a row.
    #[test]
    fn a_seed_lands_between_begin_and_end_cut_exactly_against_live_output() {
        if !tmux_available() {
            eprintln!("native_term seed test: tmux not on PATH, skipping");
            return;
        }
        let id = "raum-native-seed-cut";
        let server = Server::start("cut");
        server.run(
            id,
            "sh -c 'i=0; while :; do i=$((i+1)); printf \"tick%d\\n\" $i; sleep 0.003; done'",
            (60, 12),
        );
        claim(id);
        assert!(record_size(
            &mut grid_state().lock().expect("grid"),
            id,
            60,
            12
        ));
        let route = route_of(id);
        let delivering = route.clone();
        let bridge = raum_tmux::attach_via_control(
            &server.0,
            id,
            12,
            Box::new(move |bytes| {
                delivering.deliver(&bytes);
                true
            }),
            Box::new(|_| {}),
        )
        .expect("control bridge");
        let mut seen: Vec<fed::Fed> = Vec::new();
        let gather = |seen: &mut Vec<fed::Fed>| seen.extend(fed::take(id));
        wait_until("live output", || {
            gather(&mut seen);
            seen.iter()
                .filter_map(|f| match f {
                    fed::Fed::Bytes(b) => Some(ticks(b).len()),
                    _ => None,
                })
                .sum::<usize>()
                > 20
        });
        for round in 0..3 {
            seen.clear();
            let outcome = seed_blocking(&server.0, id, &route, (60, 12), Some(&bridge));
            assert_eq!(outcome, SeedOutcome::Seeded, "round {round}");
            assert!(!route.gate().is_holding());
            wait_until("output after the seed", || {
                gather(&mut seen);
                let after = seen.iter().position(|f| *f == fed::Fed::End);
                after.is_some_and(|end| {
                    seen[end + 1..]
                        .iter()
                        .filter_map(|f| match f {
                            fed::Fed::Bytes(b) => Some(ticks(b).len()),
                            _ => None,
                        })
                        .sum::<usize>()
                        > 5
                })
            });
            let begin = seen
                .iter()
                .position(|f| matches!(f, fed::Fed::Begin(_)))
                .expect("begin");
            let fed::Fed::Begin(rows) = seen[begin] else {
                unreachable!()
            };
            assert!(
                rows > 0 && rows <= i64::from(seed::SEED_HISTORY_LINES),
                "{rows}"
            );
            let fed::Fed::Bytes(seed_bytes) = &seen[begin + 1] else {
                panic!("the seed follows begin: {:?}", seen[begin + 1]);
            };
            assert!(seed_bytes.starts_with(b"\x1bc\x1b[?2026h"));
            assert!(seed_bytes.ends_with(b"\x1b[?2026l"));
            assert_eq!(seen[begin + 2], fed::Fed::End, "one feed, then end");
            assert_eq!(
                seen.iter()
                    .filter(|f| matches!(f, fed::Fed::Begin(_)))
                    .count(),
                1
            );
            let seeded = ticks(seed_bytes).len();
            assert!(seeded > 0, "the seed holds ticks");
            let across = consecutive(&lines_across_the_seed(
                seed_bytes,
                &output_bytes(&seen[begin + 3..]),
            ));
            assert!(
                across.is_ok(),
                "round {round}: live output resumes exactly where the seed ends \
                 (the seed holds {seeded} ticks): {across:?}"
            );
        }
        drop(bridge);
        forget_session(id);
        let _ = fed::take(id);
    }

    /// A deep seed (history on demand) through `seed_blocking`: its older
    /// rows are captured before the hold — live output keeps reaching the
    /// terminal meanwhile — and only the rest at the cut. The terminal gets
    /// begin (with every row the seed carries), the whole window in one
    /// feed, every row once and in order, end, then live output resuming
    /// exactly after the seed.
    #[test]
    fn a_deep_seed_takes_its_older_rows_before_the_hold() {
        if !tmux_available() {
            return;
        }
        let id = "raum-native-seed-deep";
        let server = Server::start("deep");
        server.run(
            id,
            "sh -c 'awk \"BEGIN { for (i = 1; i <= 30000; i++) printf \\\"tick%d\\\\n\\\", i }\"; \
             i=30000; while :; do i=$((i+1)); printf \"tick%d\\n\" $i; sleep 0.001; done'",
            (60, 12),
        );
        claim(id);
        assert!(record_size(
            &mut grid_state().lock().expect("grid"),
            id,
            60,
            12
        ));
        let route = route_of(id);
        let delivering = route.clone();
        let bridge = raum_tmux::attach_via_control(
            &server.0,
            id,
            12,
            Box::new(move |bytes| {
                delivering.deliver(&bytes);
                true
            }),
            Box::new(|_| {}),
        )
        .expect("control bridge");
        wait_until("a deep history", || {
            server
                .0
                .seed_target(id)
                .ok()
                .flatten()
                .is_some_and(|t| t.history_size >= 29_000)
        });
        let target = server.0.seed_target(id).expect("lookup").expect("session");
        if !server.0.capture_takes_row_formats(&target.pane_id) {
            eprintln!("native_term deep seed test: no row formats in this tmux, skipping");
            forget_session(id);
            return;
        }
        // The terminal has a 10 000-row seed and asked for more.
        route
            .history()
            .landed(seed::SEED_HISTORY_LINES, target.history_size, 0);
        assert_eq!(
            route
                .history()
                .deepen(target.history_size, request(10_000, 90_000), false),
            Some(20_000)
        );
        // Whether live output reached the terminal during a seed's first
        // phase depends on timing (a 10 000-row head takes ~10 ms): it must
        // in at least one of three seeds. Every seed must be exact.
        let mut flowed = false;
        for round in 0..3 {
            let _ = fed::take(id);
            let outcome = seed_blocking(&server.0, id, &route, (60, 12), Some(&bridge));
            assert_eq!(outcome, SeedOutcome::Seeded, "round {round}");
            let mut seen = fed::take(id);
            wait_until("output after the seed", || {
                seen.extend(fed::take(id));
                let end = seen.iter().position(|f| *f == fed::Fed::End);
                end.is_some_and(|end| {
                    seen[end + 1..]
                        .iter()
                        .filter_map(|f| match f {
                            fed::Fed::Bytes(b) => Some(ticks(b).len()),
                            _ => None,
                        })
                        .sum::<usize>()
                        > 5
                })
            });
            let begin = seen
                .iter()
                .position(|f| matches!(f, fed::Fed::Begin(_)))
                .expect("begin");
            flowed |= seen[..begin]
                .iter()
                .any(|f| matches!(f, fed::Fed::Bytes(b) if !ticks(b).is_empty()));
            let fed::Fed::Begin(rows) = seen[begin] else {
                unreachable!()
            };
            let fed::Fed::Bytes(seed_bytes) = &seen[begin + 1] else {
                panic!("the seed follows begin");
            };
            assert_eq!(seen[begin + 2], fed::Fed::End);
            let window = ticks(seed_bytes);
            assert!(window.len() >= 20_000, "round {round}: {}", window.len());
            assert!(rows >= 20_000, "round {round}: {rows}");
            let across = consecutive(&lines_across_the_seed(
                seed_bytes,
                &output_bytes(&seen[begin + 3..]),
            ));
            assert!(
                across.is_ok(),
                "round {round}: every row once, and live output resuming exactly where \
                 the seed ends (the seed holds {} ticks): {across:?}",
                window.len()
            );
        }
        assert!(
            flowed,
            "live output reached the terminal while the older rows were captured"
        );
        drop(bridge);
        forget_session(id);
        let _ = fed::take(id);
    }

    /// A seed that finds no tmux session leaves the hold `run_seed` took
    /// (the caller replays the stored snapshot); the hold guard releases it
    /// whatever happens, delivering what it kept — no begin/end without a
    /// seed.
    #[test]
    fn a_missing_session_keeps_the_hold_until_the_guard_releases_it() {
        if !tmux_available() {
            return;
        }
        let id = "raum-native-seed-missing";
        let server = Server::start("missing");
        claim(id);
        let route = route_of(id);
        {
            // As `run_seed` holds a seed of at most 10 000 rows.
            route.hold();
            let _guard = HoldGuard(route.clone());
            let outcome = seed_blocking(&server.0, id, &route, (80, 24), None);
            assert_eq!(outcome, SeedOutcome::Missing);
            assert!(route.gate().is_holding());
            route.deliver(b"kept");
            assert!(fed::take(id).is_empty(), "held, not fed");
        }
        assert!(!route.gate().is_holding());
        assert_eq!(fed::take(id), vec![fed::Fed::Bytes(b"kept".to_vec())]);
        forget_session(id);
    }

    /// A replay never leaves a hold behind: a live session whose route is
    /// held for a seed no queued job will run is seeded at once; a dead one
    /// shows its snapshot and the hold ends — unless a queued seed owns it.
    #[test]
    fn a_replay_ends_or_hands_on_every_hold() {
        assert_eq!(replay_step(true, true, false), ReplayStep::Seed);
        assert_eq!(replay_step(true, true, true), ReplayStep::Nothing);
        assert_eq!(replay_step(true, false, false), ReplayStep::Nothing);
        assert_eq!(
            replay_step(false, true, false),
            ReplayStep::Replay { release_hold: true }
        );
        assert_eq!(
            replay_step(false, true, true),
            ReplayStep::Replay {
                release_hold: false
            }
        );

        let id = "raum-replay-seed-pending";
        assert!(!seed_pending(id));
        jobs().lock().expect("jobs").insert(
            id.to_string(),
            JobSlot {
                running: true,
                running_deeper: false,
                pending: Some(Job::Replay),
            },
        );
        assert!(!seed_pending(id), "a replay is not a seed");
        jobs()
            .lock()
            .expect("jobs")
            .get_mut(id)
            .expect("slot")
            .pending = Some(Job::seed(Some(Instant::now())));
        assert!(seed_pending(id));
        forget_session(id);
        assert!(!seed_pending(id));
        jobs().lock().expect("jobs").remove(id);
    }

    /// The first live output after a seed drops the rest of a character
    /// the cut split; the seed itself and later output are untouched.
    #[test]
    fn a_seed_drops_the_tail_of_a_character_cut_before_it() {
        let id = "raum-seed-utf8-seam";
        claim(id);
        let route = route_of(id);
        route.hold();
        let mark = route.mark();
        route.deliver(b"\xa9after");
        assert!(!route.finish(Some(b"SEED"), &[], 10, mark));
        route.deliver(b"\xa9live");
        assert_eq!(
            fed::take(id),
            vec![
                fed::Fed::Begin(10),
                fed::Fed::Bytes(b"SEED".to_vec()),
                fed::Fed::End,
                fed::Fed::Bytes(b"after".to_vec()),
                fed::Fed::Bytes(b"\xa9live".to_vec()),
            ]
        );
        forget_session(id);
    }

    /// The escape sequence tmux was in the middle of at the cut goes right
    /// after the seed's end and before the output held after the cut, which
    /// completes it — whole, once, with nothing dropped.
    #[test]
    fn a_seed_carries_the_sequence_the_cut_split_into_the_live_output() {
        let id = "raum-seed-pending-seam";
        claim(id);
        let route = route_of(id);
        route.hold();
        route.deliver(b"before the cut");
        let mark = route.mark();
        route.deliver(b"1mred");
        assert!(!route.finish(Some(b"SEED"), b"\x1b[3", 10, mark));
        route.deliver(b"\xa9live");
        assert_eq!(
            fed::take(id),
            vec![
                fed::Fed::Begin(10),
                fed::Fed::Bytes(b"SEED".to_vec()),
                fed::Fed::End,
                fed::Fed::Bytes(b"\x1b[3".to_vec()),
                fed::Fed::Bytes(b"1mred".to_vec()),
                fed::Fed::Bytes(b"\xa9live".to_vec()),
            ]
        );
        forget_session(id);
    }

    /// Snapshots in memory: tests never touch the user's snapshot directory.
    #[derive(Default)]
    struct MemStore(Mutex<HashMap<String, Vec<u8>>>);

    impl snapshots::Store for MemStore {
        fn load(&self, session_id: &str) -> std::io::Result<Option<Vec<u8>>> {
            Ok(self.0.lock().expect("store").get(session_id).cloned())
        }

        fn persist(&self, session_id: &str, bytes: &[u8]) -> std::io::Result<bool> {
            self.0
                .lock()
                .expect("store")
                .insert(session_id.to_string(), bytes.to_vec());
            Ok(true)
        }
    }

    /// A shell respawned after a reboot (NEW) continues the old one (OLD),
    /// whose snapshot an earlier raum's web terminal wrote while an nvim with
    /// mouse and focus reporting ran. The continued history keeps only text and
    /// colours. After an app restart (every in-memory link gone, tmux
    /// alive) NEW's next snapshot still carries the old rows: the link is
    /// read back from NEW's own snapshot — and survives the restart after.
    #[test]
    fn a_continued_history_survives_an_app_restart_without_its_modes() {
        if !tmux_available() {
            return;
        }
        use std::fmt::Write as _;
        let (new, old) = ("raum-continue-new", "raum-continue-old");
        let store = MemStore::default();
        let mut web = String::new();
        for i in 1..=30 {
            let _ = write!(web, "old {i}\r\n");
        }
        web.push_str(
            "\x1b[?1004h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h\x1b[?1h\x1b=\x1b[?2004h\
             \x1b[?1049h\x1b[12;5H",
        );
        snapshots::Store::persist(&store, old, web.as_bytes()).expect("old snapshot");

        assert!(register_continuation_in(&store, new, old));
        let earlier = continuation_in(&store, new).expect("registered");
        let text = String::from_utf8_lossy(&earlier).into_owned();
        assert!(
            text.starts_with("old 1\r\n") && text.contains("old 30"),
            "{text:?}"
        );
        assert!(
            !text.contains("\x1b[?") && !text.contains("\x1b="),
            "{text:?}"
        );

        let server = Server::start("continue");
        server.run(
            new,
            "sh -c 'i=1; while [ $i -le 5 ]; do echo \"new $i\"; i=$((i+1)); done; exec sleep 60'",
            (40, 10),
        );
        wait_until("the new shell's output", || {
            server
                .0
                .capture_visible_text(new)
                .is_ok_and(|t| t.contains("new 5"))
        });

        for restart in 0..2 {
            // The app restarts: nothing of the link, nor of what was last
            // written, is left in memory.
            continuations().lock().expect("map").remove(new);
            snapshots::forget(new);
            let earlier = continuation_in(&store, new).expect("read back from the snapshot");
            let written =
                snapshots::write_native_to(&store, &server.0, new, Some(&earlier), |_| true)
                    .expect("write");
            assert_eq!(written, snapshots::Written::Yes);
            let snapshot = snapshots::Store::load(&store, new)
                .expect("load")
                .expect("NEW's snapshot");
            let text = String::from_utf8_lossy(&snapshot).into_owned();
            assert!(
                text.contains("old 30") && text.contains("new 5"),
                "restart {restart}: {text:?}"
            );
            assert!(text.find("old 30") < text.find("new 1"), "old rows first");
            assert!(!text.contains("\x1b[?1004h"), "no modes carried on");
            assert_eq!(text.matches("raum-continued-above").count(), 1);
            assert_eq!(snapshots::continued_part(&snapshot), Some(&earlier[..]));
            // The same capture again is not rewritten (review 8, M8).
            let again =
                snapshots::write_native_to(&store, &server.0, new, Some(&earlier), |_| true)
                    .expect("write again");
            assert_eq!(again, snapshots::Written::Unchanged);
        }
        forget_session(new);
        assert!(!continuations().lock().expect("map").contains_key(new));
    }

    #[test]
    fn search_and_perform_arguments_are_validated() {
        assert_eq!(search_direction(-1), Ok(-1));
        assert_eq!(search_direction(0), Ok(0));
        assert_eq!(search_direction(1), Ok(1));
        for bad in [2, -2, i64::MAX] {
            assert!(search_direction(bad).is_err_and(|e| e.starts_with("invalid:")));
        }
        for action in PERFORM_ACTIONS {
            assert_eq!(
                perform_action(action).expect(action).as_bytes(),
                action.as_bytes()
            );
        }
        for bad in ["", "Copy", "select all", "scroll", "paste\0"] {
            assert!(
                perform_action(bad).is_err_and(|e| e.starts_with("invalid:")),
                "{bad:?}"
            );
        }
        // Invalid input is reported before anything else is looked at.
        assert!(
            native_grid_search("raum-x".into(), None, 3).is_err_and(|e| e.starts_with("invalid:"))
        );
        assert!(
            native_grid_perform("raum-x".into(), "explode".into())
                .is_err_and(|e| e.starts_with("invalid:"))
        );
        assert!(
            native_grid_search("raum-x".into(), Some("a\0b".into()), 0)
                .is_err_and(|e| e.starts_with("invalid:"))
        );
    }

    /// A session no snapshot draws natively has no terminal to search: the
    /// call says so instead of waiting for an answer that never comes. (In a
    /// test the library is usually absent, which is reported first.)
    #[test]
    fn search_and_perform_need_a_native_terminal() {
        let search = native_grid_search("raum-not-routed".into(), Some("x".into()), 0);
        let perform = native_grid_perform("raum-not-routed".into(), "copy".into());
        for result in [search, perform] {
            let error = result.expect_err("no grid in a test");
            assert!(
                error.starts_with("unavailable:") || error.starts_with("not-native:"),
                "{error}"
            );
        }
        assert!(native_terminal("").is_err_and(|e| e.starts_with("invalid:")));
        assert!(native_terminal("raum-not-routed").is_err_and(|e| e.starts_with("not-native:")));
    }

    /// The bridge of a session the grid draws opens at its native terminal's
    /// size — only while it is routed and has reported one.
    #[test]
    fn a_bridge_opens_at_the_native_size_only_while_routed() {
        let id = "raum-bridge-size";
        assert_eq!(bridge_size(id), None);
        claim_route(&mut grid_state().lock().expect("grid"), id);
        assert_eq!(bridge_size(id), None, "no size reported yet");
        assert!(record_size(
            &mut grid_state().lock().expect("grid"),
            id,
            132,
            41
        ));
        assert_eq!(bridge_size(id), Some((132, 41)));
        release_route(&mut grid_state().lock().expect("grid"), id);
        assert_eq!(bridge_size(id), None, "no terminal owns the size any more");
    }

    /// A routed terminal that has not reported yet (a parked pane shown
    /// again) is waited for, briefly; anything else answers at once.
    #[tokio::test]
    async fn a_reattach_waits_briefly_for_a_new_terminal_to_report_its_size() {
        let id = "raum-bridge-size-soon";
        let wait = Duration::from_secs(5);
        let started = Instant::now();
        assert_eq!(bridge_size_soon(id, wait).await, None);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "not routed: no wait"
        );

        claim_route(&mut grid_state().lock().expect("grid"), id);
        let reporter = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            record_size(&mut grid_state().lock().expect("grid"), id, 90, 30);
        });
        assert_eq!(bridge_size_soon(id, wait).await, Some((90, 30)));
        reporter.await.expect("reporter");

        // Never reports: gives up after the wait.
        let silent = "raum-bridge-size-silent";
        claim_route(&mut grid_state().lock().expect("grid"), silent);
        let started = Instant::now();
        assert_eq!(
            bridge_size_soon(silent, Duration::from_millis(60)).await,
            None
        );
        assert!(started.elapsed() >= Duration::from_millis(60));
        for session in [id, silent] {
            release_route(&mut grid_state().lock().expect("grid"), session);
        }
    }

    #[test]
    fn only_dead_recoverable_ghosts_trigger_a_replay() {
        assert_eq!(
            recoverable_ghost(
                r#"{"session_id":"raum-x","kind":"claude-code","dead":true,"recoverable_after_reboot":true}"#
            )
            .as_deref(),
            Some("raum-x")
        );
        // A dead pane on a warm server keeps its tmux content: no replay.
        assert_eq!(
            recoverable_ghost(r#"{"session_id":"raum-x","dead":true}"#),
            None
        );
        // A live upsert (dead is skipped from the wire when false).
        assert_eq!(recoverable_ghost(r#"{"session_id":"raum-x"}"#), None);
        assert_eq!(recoverable_ghost("not json"), None);
    }

    fn claim(session: &str) {
        claim_route(&mut grid_state().lock().expect("grid"), session);
    }

    fn release(session: &str) {
        release_route(&mut grid_state().lock().expect("grid"), session);
    }

    /// Parking releases a session from the grid; its bridge lives on, so its
    /// output is still written once due (the review's finding: it was
    /// dropped with the route). Whether the grid draws a session plays no
    /// part in the schedule, and a session that is no longer live loses its
    /// schedule unless a write is in flight.
    #[test]
    fn a_parked_session_keeps_its_pending_snapshot() {
        let id = "raum-park-snapshot";
        claim(id);
        let live = vec![id.to_string()];
        let t0 = Instant::now();
        let activity: HashMap<Arc<str>, Instant> = HashMap::from([(Arc::from(id), t0)]);
        let mut table = HashMap::new();
        // Output just now: not due yet.
        assert!(due_snapshots(&mut table, &live, &activity, t0).is_empty());

        // Parked before the debounce ran out.
        release(id);
        assert!(!is_attached(id));
        let due = due_snapshots(
            &mut table,
            &live,
            &activity,
            t0 + snapshots::SNAPSHOT_DEBOUNCE,
        );
        assert_eq!(due, vec![(id.to_string(), Some(t0))]);
        assert!(table[id].in_flight);

        // Its bridge went while the write ran: the track stays until the
        // write is done, then goes with the session.
        let _ = due_snapshots(&mut table, &[], &activity, t0);
        assert!(table.contains_key(id), "kept while in flight");
        table.get_mut(id).expect("track").finished(Some(t0));
        let _ = due_snapshots(&mut table, &[], &activity, t0);
        assert!(!table.contains_key(id), "its schedule goes with it");
        forget_session(id);
    }

    /// Everything kept per session goes when the session ends; a bridge
    /// still holding the old slot sees 0 (not drawn) and cannot bring the
    /// entry back.
    #[test]
    fn forgetting_a_session_clears_every_native_map() {
        let id = "raum-forget";
        claim(id);
        assert!(record_size(
            &mut grid_state().lock().expect("grid"),
            id,
            80,
            24
        ));
        let held = slot_arc(id);
        assert_ne!(held.load(Ordering::Relaxed), 0);
        tracks()
            .lock()
            .expect("tracks")
            .insert(id.to_string(), Track::default());
        jobs().lock().expect("jobs").insert(
            id.to_string(),
            JobSlot {
                pending: Some(Job::Replay),
                ..JobSlot::default()
            },
        );
        input::set_mirrored(vec![id.to_string()]);

        forget_session(id);
        assert_eq!(
            held.load(Ordering::Relaxed),
            0,
            "the old bridge's output goes nowhere"
        );
        assert!(!slots().lock().expect("slots").contains_key(id));
        assert!(!is_attached(id));
        assert_eq!(bridge_size(id), None);
        assert!(!tracks().lock().expect("tracks").contains_key(id));
        assert!(!jobs().lock().expect("jobs").contains_key(id));
        assert!(
            !slots().lock().expect("slots").contains_key(id),
            "not resurrected"
        );
        input::set_mirrored(Vec::new());
    }

    /// One worker per session, however requests and a worker's exit
    /// interleave: jobs of one session never run at the same time. Threads
    /// stand in for the async workers; the queue logic is the real one.
    #[test]
    fn one_job_worker_per_session_under_concurrent_requests() {
        use std::sync::atomic::AtomicUsize;
        let id = "raum-job-hammer";
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let ran = Arc::new(AtomicUsize::new(0));
        let workers = Arc::new(Mutex::new(Vec::new()));
        let requesters: Vec<_> = (0..4)
            .map(|_| {
                let (running, most, ran, workers) =
                    (running.clone(), most.clone(), ran.clone(), workers.clone());
                std::thread::spawn(move || {
                    for _ in 0..2_000 {
                        if !enqueue_job(id, Job::Replay) {
                            continue;
                        }
                        let (running, most, ran) = (running.clone(), most.clone(), ran.clone());
                        let worker = std::thread::spawn(move || {
                            let mut done = WorkerDone::new(id);
                            while next_job(id, &mut done).is_some() {
                                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                                most.fetch_max(now, Ordering::SeqCst);
                                ran.fetch_add(1, Ordering::SeqCst);
                                std::thread::yield_now();
                                running.fetch_sub(1, Ordering::SeqCst);
                            }
                        });
                        workers.lock().expect("workers").push(worker);
                    }
                })
            })
            .collect();
        for requester in requesters {
            requester.join().expect("requester");
        }
        let workers = std::mem::take(&mut *workers.lock().expect("workers"));
        for worker in workers {
            worker.join().expect("worker");
        }
        assert_eq!(
            most.load(Ordering::SeqCst),
            1,
            "two jobs of one session ran at once"
        );
        assert!(ran.load(Ordering::SeqCst) > 0);
        assert!(
            !jobs().lock().expect("jobs").contains_key(id),
            "every worker retired"
        );
    }

    /// A worker that dies without retiring (a panic) frees the slot, and the
    /// job it left pending starts with the next request.
    #[test]
    fn a_worker_that_panics_hands_its_pending_job_on() {
        let id = "raum-job-panic";
        assert!(enqueue_job(id, Job::Replay));
        {
            let mut done = WorkerDone::new(id);
            assert_eq!(next_job(id, &mut done), Some(Job::Replay));
            // A new request while it "runs": no second worker.
            assert!(!enqueue_job(id, Job::seed(None)));
            // It ends here without retiring.
        }
        assert!(
            enqueue_job(id, Job::Replay),
            "the next request starts a worker"
        );
        let mut done = WorkerDone::new(id);
        assert_eq!(next_job(id, &mut done), Some(Job::Replay));
        assert_eq!(next_job(id, &mut done), None);
    }

    /// History requests are idempotent while one is being answered: a
    /// request that arrives while a deeper seed runs adds no second step,
    /// one that arrives while another job runs is queued, and once the
    /// deeper seed is done the next request is taken again.
    #[test]
    fn a_history_request_while_a_deeper_seed_runs_is_dropped() {
        let id = "raum-job-deeper";
        let request = Job::Deepen(seed::Deeper::default());
        assert!(enqueue_job(id, request), "starts a worker");
        let mut done = WorkerDone::new(id);
        assert_eq!(next_job(id, &mut done), Some(request));
        // The deeper seed runs: a second request from the same scroll.
        assert!(!enqueue_job(id, request));
        assert!(jobs().lock().expect("jobs")[id].pending.is_none());
        // A seed for a new bridge still queues; the scroll's request does not
        // ride along on it either.
        assert!(!enqueue_job(id, Job::seed(None)));
        assert!(!enqueue_job(id, request));
        assert_eq!(
            jobs().lock().expect("jobs")[id].pending,
            Some(Job::seed(None)),
            "the request was dropped, the seed kept"
        );
        // The plain seed runs: requests are queued again.
        assert_eq!(next_job(id, &mut done), Some(Job::seed(None)));
        assert!(!enqueue_job(id, request));
        assert_eq!(next_job(id, &mut done), Some(request));
        // The deeper seed has landed and its job still resizes tmux: a
        // request made now (the library re-armed on the landing) is queued.
        assert!(!enqueue_job(id, request));
        assert!(
            jobs().lock().expect("jobs")[id].pending.is_none(),
            "dropped while it runs"
        );
        request_answered(id);
        assert!(!enqueue_job(id, request));
        assert_eq!(
            jobs().lock().expect("jobs")[id].pending,
            Some(request),
            "queued once landed"
        );
        assert_eq!(next_job(id, &mut done), Some(request));
        assert_eq!(next_job(id, &mut done), None);
        assert!(!jobs().lock().expect("jobs").contains_key(id));
    }

    /// The first chunk after a quiet second is reported at once; the rest of
    /// that second is not.
    #[test]
    fn output_activity_is_reported_on_the_leading_edge_at_most_once_a_second() {
        let reported = AtomicU64::new(0);
        assert!(claim_activity_report(&reported, 5));
        assert!(!claim_activity_report(&reported, 6));
        assert!(!claim_activity_report(&reported, 1_004));
        assert!(claim_activity_report(&reported, 1_005));
        assert!(!claim_activity_report(&reported, 1_500));
        // Quiet for a while, then output again: reported at once.
        assert!(claim_activity_report(&reported, 60_000));
        // Time 0 still counts as reported.
        let at_zero = AtomicU64::new(0);
        assert!(claim_activity_report(&at_zero, 0));
        assert!(!claim_activity_report(&at_zero, 10));
    }

    fn candidate(dir: &str) -> Candidate {
        Candidate {
            library: PathBuf::from(dir).join(LIBRARY_FILE),
            resources: PathBuf::from(dir).join(GHOSTTY_RESOURCES),
        }
    }

    #[test]
    fn the_library_of_an_app_bundle_is_in_its_frameworks() {
        let exe = Path::new("/Applications/raum.app/Contents/MacOS/raum");
        assert_eq!(
            bundled_candidate(exe),
            Some(Candidate {
                library: PathBuf::from(
                    "/Applications/raum.app/Contents/Frameworks/libRaumTerm.dylib"
                ),
                resources: PathBuf::from(
                    "/Applications/raum.app/Contents/Resources/GhosttyKit_GhosttyTerminal.bundle"
                ),
            })
        );
        for outside in [
            "/usr/local/bin/raum",
            "/target/debug/raum",
            "/x/Contents/MacOS/raum",
            "/x/raum.app/MacOS/raum",
            "/x/raum.app/Contents/Resources/raum",
            "raum",
        ] {
            assert_eq!(bundled_candidate(Path::new(outside)), None, "{outside}");
        }
    }

    #[test]
    fn which_library_is_loaded() {
        let in_app = Path::new("/A/raum.app/Contents/MacOS/raum");
        let loose = Path::new("/repo/target/debug/raum");
        let tree = Some(candidate("/repo/native/out"));
        let all = |_: &Candidate| Ok(());
        let none = |c: &Candidate| Err(format!("missing {}", c.library.display()));
        let bundled = PathBuf::from("/A/raum.app/Contents/Frameworks/libRaumTerm.dylib");

        // A release build gets neither the override nor the in-tree path:
        // only its own bundle, and only with Ghostty's resources there.
        assert_eq!(
            choose_library(Some(in_app), None, None, all),
            Ok(bundled.clone())
        );
        assert_eq!(
            choose_library(Some(in_app), None, None, none),
            Err(format!("missing {}", bundled.display())),
            "the check's reason is the answer"
        );
        let outside = choose_library(Some(loose), None, None, all).expect_err("not in a bundle");
        assert!(
            outside.contains("not running from its app bundle") && outside.contains("debug/raum"),
            "{outside}"
        );
        assert!(choose_library(None, None, None, all).is_err());

        // Debug: the override, and nothing else, when set.
        assert_eq!(
            choose_library(
                Some(in_app),
                Some("/my/lib.dylib".into()),
                tree.clone(),
                none
            ),
            Ok(PathBuf::from("/my/lib.dylib"))
        );
        // From a bundle: the bundled library, never the tree's.
        assert!(choose_library(Some(in_app), None, tree.clone(), none).is_err());
        assert_eq!(
            choose_library(Some(in_app), None, tree.clone(), all),
            Ok(bundled)
        );
        // Not from a bundle: the tree's build output, if complete.
        assert_eq!(
            choose_library(Some(loose), None, tree.clone(), all),
            Ok(PathBuf::from("/repo/native/out/libRaumTerm.dylib"))
        );
        assert_eq!(
            choose_library(Some(loose), None, tree, none),
            Err("missing /repo/native/out/libRaumTerm.dylib".to_string())
        );
    }

    /// A candidate counts only with the dylib a file and the resource bundle
    /// a directory beside it; otherwise it says which is missing, and where.
    #[test]
    fn a_library_without_its_resource_bundle_is_not_usable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let found = Candidate {
            library: dir.path().join(LIBRARY_FILE),
            resources: dir.path().join(GHOSTTY_RESOURCES),
        };
        let missing = found.check().expect_err("nothing there");
        assert!(
            missing.contains("library is missing") && missing.contains(LIBRARY_FILE),
            "{missing}"
        );
        std::fs::write(&found.library, b"").expect("dylib");
        let missing = found.check().expect_err("resource bundle missing");
        assert!(
            missing.contains("resource bundle is missing") && missing.contains(GHOSTTY_RESOURCES),
            "{missing}"
        );
        std::fs::write(&found.resources, b"").expect("a file, not a bundle");
        assert!(found.check().is_err(), "resource bundle is not a directory");
        std::fs::remove_file(&found.resources).expect("remove");
        std::fs::create_dir(&found.resources).expect("bundle");
        assert_eq!(found.check(), Ok(()));
    }

    /// A file that is not a library, or a library without the grid's
    /// symbols, does not load, and the reason names the file.
    #[test]
    fn a_broken_library_does_not_load_and_says_why() {
        let dir = tempfile::tempdir().expect("tempdir");
        let junk = dir.path().join(LIBRARY_FILE);
        std::fs::write(&junk, b"not a Mach-O file").expect("junk");
        let reason = load(&junk).err().expect("junk is no library");
        assert!(
            reason.contains("could not be loaded") && reason.contains(LIBRARY_FILE),
            "{reason}"
        );
        // A real dynamic library that is not raum's: no `raum_grid_*`.
        let reason = load(Path::new("/usr/lib/libSystem.B.dylib"))
            .err()
            .expect("not raum's library");
        assert!(
            reason.contains("does not match") && reason.contains("raum_grid_"),
            "{reason}"
        );
    }

    /// What `native_grid_status` answers, on the wire (contract 9).
    #[test]
    fn the_status_names_the_reason_only_when_not_loaded() {
        let missing = NativeGridStatus::of(Err("The native terminal library is missing (/x)."));
        assert_eq!(
            serde_json::to_value(&missing).expect("json"),
            serde_json::json!({
                "loaded": false,
                "reason": "The native terminal library is missing (/x).",
            })
        );
        let error = unavailable("The native terminal library is missing (/x).");
        assert!(error.starts_with("unavailable: "), "{error}");
        assert!(error.ends_with("missing (/x)."), "{error}");
    }

    /// The in-tree path is the directory `task native:build` writes.
    #[test]
    fn the_in_tree_library_is_the_swift_build_output() {
        let tree = in_tree_candidate();
        assert!(
            tree.library
                .ends_with("native/RaumTerm/.build/out/Products/Release/libRaumTerm.dylib")
        );
        assert_eq!(tree.library.parent(), tree.resources.parent());
    }
}
