//! The native terminal grid inside raum's window (`native/PLAN.md`).
//!
//! The views come from `native/RaumTerm`, a Swift dynamic library loaded at
//! runtime; if it has not been built (or was built before the grid existed),
//! every entry point here reports "unavailable" and raum runs entirely on the
//! webview.
//!
//! One native view per window draws every pane's frame, header, tabs, dividers
//! and — for agent panes — the terminal body. The frontend sends the whole
//! layout as a snapshot ([`native_grid_apply`]) and gets the user's gestures
//! back as `native-grid:event`s.
//!
//! Data path for a session the snapshot draws natively (`nativeBody: true`):
//!   * output: the bridge's data callback hands each tmux chunk to [`feed`]
//!     — straight from the bridge thread into the native view, never through
//!     the webview (see the slot read in `commands/terminal/bridge.rs`);
//!   * input: the view reports the bytes the user typed (an `input` grid
//!     event), which go to the session's bridge like keystrokes from the
//!     webview do;
//!   * size: the view owns the grid (its cell metrics are Ghostty's), so its
//!     `resize` events drive the tmux window and webview-origin resizes for
//!     the session are ignored while it is native ([`is_attached`]).
//!
//! A snapshot that stops marking a session native (its tab closed, its pane
//! parked, the grid torn down) hands the session back to the webview before
//! the grid sees that snapshot; marking it native again routes it back and
//! re-arms the first-size repaint ([`spawn_resize`]).
//!
//! macOS only.

#![allow(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::state::AppHandleState;

// Contract 2 (`native/PLAN.md`).
type GridEventCallback = extern "C" fn(*const c_char);
type GridCreateFn = unsafe extern "C" fn(*mut c_void, GridEventCallback);
type GridApplyFn = unsafe extern "C" fn(*const c_char);
type GridFeedFn = unsafe extern "C" fn(*const c_char, *const u8, isize);
type GridOverlaysFn = unsafe extern "C" fn(*const f64, isize, *const f64, isize);
type GridDestroyFn = unsafe extern "C" fn();

struct Library {
    /// Keeps the image loaded for the life of the process.
    _handle: libloading::Library,
    create: GridCreateFn,
    apply: GridApplyFn,
    feed: GridFeedFn,
    set_overlays: GridOverlaysFn,
    destroy: GridDestroyFn,
}

/// Where the Swift build puts the library. `RAUM_NATIVE_TERM_DYLIB` overrides;
/// otherwise the in-repo build output, resolved from this crate's location.
fn library_path() -> PathBuf {
    if let Some(explicit) = std::env::var_os("RAUM_NATIVE_TERM_DYLIB") {
        return PathBuf::from(explicit);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../native/RaumTerm/.build/out/Products/Release/libRaumTerm.dylib")
}

fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY.get_or_init(|| load(&library_path())).as_ref()
}

fn load(path: &Path) -> Option<Library> {
    // SAFETY: loading a dynamic library runs its initializers. This is raum's
    // own library built from `native/RaumTerm`; the symbols below are declared
    // there with exactly these C signatures.
    let handle = match unsafe { libloading::Library::new(path) } {
        Ok(handle) => handle,
        Err(error) => {
            tracing::info!(path = %path.display(), %error, "native_term: library not available");
            return None;
        }
    };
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
            ))
        })()
    };
    let (create, apply, feed, set_overlays, destroy) = match symbols {
        Ok(symbols) => symbols,
        Err(error) => {
            tracing::info!(%error, "native_term: library has no grid (built before raum_grid_*)");
            return None;
        }
    };
    tracing::info!(path = %path.display(), "native_term: library loaded");
    Some(Library {
        _handle: handle,
        create,
        apply,
        feed,
        set_overlays,
        destroy,
    })
}

/// Per-session slot holding where its output goes: 0 = the webview, anything
/// else = the grid route ([`grid_feeds`]) of a session drawn natively.
/// Bridges hold the `Arc`, so routing a session after its bridge exists still
/// reaches it.
fn slots() -> &'static Mutex<HashMap<String, Arc<AtomicU64>>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Arc<AtomicU64>>>> = OnceLock::new();
    SLOTS.get_or_init(Mutex::default)
}

static APP: OnceLock<AppHandle> = OnceLock::new();
/// Grid routes count up from 1; 0 means "the webview".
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

/// Route → session id, read by bridge threads on every chunk.
fn grid_feeds() -> &'static RwLock<HashMap<u64, Arc<CString>>> {
    static FEEDS: OnceLock<RwLock<HashMap<u64, Arc<CString>>>> = OnceLock::new();
    FEEDS.get_or_init(RwLock::default)
}

fn slot_arc(session_id: &str) -> Arc<AtomicU64> {
    let Ok(mut slots) = slots().lock() else {
        return Arc::new(AtomicU64::new(0));
    };
    slots
        .entry(session_id.to_string())
        .or_insert_with(|| Arc::new(AtomicU64::new(0)))
        .clone()
}

/// The slot a bridge reads on every chunk to find where this session's output
/// goes. Called once per bridge, when it is built.
///
/// A bridge being (re)built for a session the grid already draws (a parked
/// pane coming back, a webview reload) first resizes tmux to the *webview's*
/// terminal size. The native terminal keeps its size and will not report it
/// again, so put tmux back to it once the new bridge is registered.
pub fn slot(session_id: &str) -> Arc<AtomicU64> {
    let slot = slot_arc(session_id);
    if slot.load(Ordering::Relaxed) != 0
        && let Some(app) = APP.get()
    {
        resync_after_rebridge(app.clone(), session_id.to_string());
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
    let Some(lib) = library() else { return };
    let Ok(len) = isize::try_from(bytes.len()) else {
        return;
    };
    // Clone the id out and drop the lock before calling into the library: the
    // routes are updated on the main thread under the write lock, and the
    // library may hop to the main thread itself.
    let session = grid_feeds()
        .read()
        .ok()
        .and_then(|feeds| feeds.get(&route).cloned());
    // A route released since the bridge read its slot: the bytes are for a
    // terminal that is gone.
    let Some(session) = session else { return };
    // SAFETY: `session` is NUL-terminated and `bytes` is valid for `len`
    // bytes for the duration of the call; the library copies both.
    unsafe { (lib.feed)(session.as_ptr(), bytes.as_ptr(), len) }
}

/// Send typed bytes to the session's bridge, like keystrokes from the webview.
fn write_input(app: &AppHandle, session_id: &str, data: Vec<u8>) {
    let bridge = app
        .state::<AppHandleState>()
        .terminals
        .lock()
        .ok()
        .and_then(|reg| reg.get_bridge(session_id));
    let Some(bridge) = bridge else { return };
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = bridge.write_input(&data) {
            tracing::warn!(%error, "native_term: writing input failed");
        }
    });
}

/// Resize the session's tmux window to what its native terminal reported.
///
/// At startup the view can report its size before the session's bridge is
/// registered (the webview pane is still reattaching). Wait for it rather
/// than dropping the size — a dropped first size leaves the view blank.
/// `first`: the view starts blank (a new terminal, or one recreated when its
/// pane comes back from parking) and tmux only makes the program repaint when
/// the window size actually changes, so nudge it by one row first. Each
/// resize takes the session's resize lock, which a concurrent reattach holds
/// for its whole run, so the nudge always lands after the reattach's own
/// resizes and the window ends at the native size.
fn spawn_resize(app: AppHandle, session_id: String, cols: u16, rows: u16, first: bool) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppHandleState>();
        let (cols, rows) = (u32::from(cols), u32::from(rows));
        for _ in 0..RESIZE_ATTEMPTS {
            if !is_attached(&session_id) {
                return;
            }
            if first && rows > 1 {
                let _ =
                    crate::commands::terminal::resize_session(&state, &session_id, cols, rows - 1)
                        .await;
            }
            match crate::commands::terminal::resize_session(&state, &session_id, cols, rows).await {
                Ok(()) => return,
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

/// See [`slot`]: once the rebuilt bridge is registered with a size other than
/// the native terminal's, put tmux back to the native size.
fn resync_after_rebridge(app: AppHandle, session_id: String) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppHandleState>();
        for _ in 0..RESIZE_ATTEMPTS {
            tokio::time::sleep(RESIZE_RETRY_DELAY).await;
            if !is_attached(&session_id) {
                return;
            }
            let native = grid_state()
                .lock()
                .ok()
                .and_then(|grid| grid.sizes.get(&session_id).copied());
            let Some((cols, rows)) = native else { continue };
            let registered = state
                .terminals
                .lock()
                .ok()
                .and_then(|reg| reg.get_bridge_and_size(&session_id))
                .map(|(_, c, r)| (c, r));
            // Not registered yet, or registered at the native size already
            // (the old bridge is still in place, or the sizes happen to
            // agree): look again shortly.
            if registered.is_none_or(|size| size == (cols, rows)) {
                continue;
            }
            let result = crate::commands::terminal::resize_session(
                &state,
                &session_id,
                u32::from(cols),
                u32::from(rows),
            )
            .await;
            if let Err(error) = result {
                tracing::warn!(%error, session_id = %session_id, "native_term: resync failed");
            }
            return;
        }
    });
}

const RESIZE_ATTEMPTS: u32 = 40;
const RESIZE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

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
/// reported its size yet (its first report repaints it).
fn claim_route(grid: &mut GridState, session_id: &str) {
    let Ok(name) = CString::new(session_id) else {
        return;
    };
    let slot = slot_arc(session_id);
    let route = NEXT_ROUTE.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut feeds) = grid_feeds().write() {
        // A stale route left in the slot (not in `routes`) goes with it.
        feeds.remove(&slot.load(Ordering::Relaxed));
        feeds.insert(route, Arc::new(name));
    }
    grid.routes.insert(session_id.to_string(), route);
    grid.awaiting_first_size.insert(session_id.to_string());
    slot.store(route, Ordering::Relaxed);
}

/// Hand `session_id`'s output back to the webview. From here on its chunks go
/// to the webview's channel (or nowhere, while the webview terminal is
/// parked), webview resizes reach tmux again, and its last native size is
/// forgotten.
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

/// A grid event (contract 3). `input` and `resize` are handled here; every
/// other event goes to the frontend as `native-grid:event`. Main thread.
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
            if let Some(data) = data.filter(|data| !data.is_empty()) {
                write_input(app, session_id, data);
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
                return;
            }
            let first = grid_state()
                .lock()
                .is_ok_and(|mut grid| record_size(&mut grid, session_id, cols, rows));
            spawn_resize(app.clone(), session_id.to_string(), cols, rows, first);
        }
        _ => {
            if let Err(error) = app.emit("native-grid:event", event) {
                tracing::warn!(%error, "native_term: emitting grid event failed");
            }
        }
    }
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

/// Whether the native library has the grid (`raum_grid_*`).
#[tauri::command]
pub fn native_grid_available() -> bool {
    library().is_some()
}

/// Replace the grid's state with `snapshot` (contract 1 in `native/PLAN.md`),
/// creating the grid over this window on first use, and route the output of
/// every session the snapshot marks `nativeBody` to it (the webview gets
/// none of it). Resolves `false` when the library has no grid.
#[tauri::command]
pub fn native_grid_apply(
    app: AppHandle,
    window: WebviewWindow,
    snapshot: serde_json::Value,
) -> Result<bool, String> {
    let Some(grid) = library() else {
        return Ok(false);
    };
    let _ = APP.set(app);
    let json = CString::new(snapshot.to_string()).map_err(|e| e.to_string())?;
    let wanted = native_body_sessions(&snapshot);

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
    // leaving the grid (closed, parked) goes back to the webview before its
    // terminal is destroyed, and output for a new one (or one coming back
    // from parking) is queued behind this (main-thread) call, so it lands on
    // a terminal that exists.
    {
        let mut state = grid_state().lock().map_err(|e| e.to_string())?;
        reconcile_routes(&mut state, &wanted);
    }
    // SAFETY: a NUL-terminated string valid for the call; parsed before
    // return. No lock is held: the library may call back synchronously.
    unsafe { (grid.apply)(json.as_ptr()) };
    Ok(true)
}

/// Replace the web overlays over the grid, in CSS pixels from the top-left of
/// the snapshot's `bounds`. `holes`: flat `[x, y, width, height, ...]`, one
/// quadruple per opaque overlay (cut out). `veils`: flat `[x, y, width,
/// height, r, g, b, a, ...]`, one octuple per translucent overlay (drawn as a
/// tint). Both pass clicks through.
#[tauri::command]
pub fn native_grid_set_overlays(holes: Vec<f64>, veils: Vec<f64>) {
    let Some(grid) = library() else { return };
    if !grid_state().lock().is_ok_and(|state| state.created) {
        return;
    }
    let (Ok(hole_count), Ok(veil_count)) = (
        isize::try_from(holes.len() / 4),
        isize::try_from(veils.len() / 8),
    ) else {
        return;
    };
    // SAFETY: each slice holds at least `count` complete entries for the
    // duration of the call; the library copies them before returning.
    unsafe {
        (grid.set_overlays)(holes.as_ptr(), hole_count, veils.as_ptr(), veil_count);
    }
}

/// Tear the grid down and hand every session's output back to the webview.
#[tauri::command]
pub fn native_grid_destroy() {
    let Some(grid) = library() else { return };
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

    fn set(sessions: &[&str]) -> HashSet<String> {
        sessions.iter().map(ToString::to_string).collect()
    }

    fn routed_name(route: u64) -> Option<Vec<u8>> {
        grid_feeds()
            .read()
            .expect("feeds")
            .get(&route)
            .map(|name| name.as_bytes().to_vec())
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
            Arc::new(CString::new("raum-route-stale").expect("name")),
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

        // Parked: output and size go back to the webview at once.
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
        // first size report repaints it.
        reconcile_routes(&mut grid, &set(&["raum-park-a", "raum-park-b"]));
        let b_again = grid.routes["raum-park-b"];
        assert_ne!(b_again, b);
        assert!(is_attached("raum-park-b"));
        assert_eq!(routed_name(b_again).as_deref(), Some(&b"raum-park-b"[..]));
        assert!(record_size(&mut grid, "raum-park-b", 100, 30));
        assert_eq!(grid.routes["raum-park-a"], a);

        // Grid torn down: everything goes back to the webview.
        reconcile_routes(&mut grid, &HashSet::new());
        assert!(!is_attached("raum-park-a"));
        assert!(!is_attached("raum-park-b"));
        assert!(grid.routes.is_empty() && grid.sizes.is_empty());
        assert!(grid.awaiting_first_size.is_empty());
    }
}
