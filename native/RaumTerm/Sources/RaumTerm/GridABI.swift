import AppKit
import GhosttyTerminal

// Contract 2 of `native/PLAN.md`: the grid's C ABI.
//
//   void raum_grid_create(void *window, RaumGridEventCallback event);
//   void raum_grid_apply(const char *json);
//   void raum_grid_feed(const char *session_id, const uint8_t *bytes, intptr_t len);
//   void raum_grid_set_overlays(const double *holes, intptr_t hole_count,
//                               const double *veils, intptr_t veil_count);
//   void raum_grid_destroy(void);
//   typedef void (*RaumGridEventCallback)(const char *json);
//
// `raum_grid_feed` may be called from any thread; everything else hops to the
// main thread. Events (contract 3) are delivered on the main thread; the
// string is valid only during the call.

/// (JSON) — a grid event. Valid only during the call. Main thread.
public typealias RaumGridEventCallback = @convention(c) (UnsafePointer<CChar>) -> Void

/// The one grid and its event sink.
@MainActor
enum GridRuntime {
    static var grid: GridView?
    static var callback: RaumGridEventCallback?
    /// A snapshot that arrived before the grid was created.
    static var pending: GridSnapshot?

    static func emit(_ event: GridEvent) {
        guard let callback, let json = event.json else { return }
        json.withCString { callback($0) }
    }
}

/// Create the grid for `window` (an `NSWindow *`), above its webview. One grid
/// per window; creating it again for the same window only swaps the callback.
@_cdecl("raum_grid_create")
public func raum_grid_create(_ window: UnsafeMutableRawPointer?, _ event: RaumGridEventCallback?) {
    guard let window else { return }
    let windowAddress = UInt(bitPattern: window)
    onMain {
        guard let pointer = UnsafeMutableRawPointer(bitPattern: windowAddress) else { return }
        let nsWindow = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
        guard let host = nsWindow.contentView else { return }
        GridRuntime.callback = event
        if let existing = GridRuntime.grid {
            if existing.window === nsWindow { return }
            existing.tearDown()
            GridRuntime.grid = nil
        }
        installEventMonitor()
        gridSessions.setFactory { id in
            InMemoryTerminalSession(
                write: { data in
                    onMain { GridRuntime.emit(.input(sessionId: id, bytes: data)) }
                },
                resize: { viewport in
                    let columns = Int(viewport.columns)
                    let rows = Int(viewport.rows)
                    onMain { GridRuntime.emit(.resize(sessionId: id, cols: columns, rows: rows)) }
                }
            )
        }
        let grid = GridView(emit: { GridRuntime.emit($0) })
        grid.isHidden = true
        // Stay pinned to the top of the content until the next snapshot.
        grid.autoresizingMask = host.isFlipped ? [] : [.minYMargin]
        host.addSubview(grid, positioned: .above, relativeTo: nil)
        GridRuntime.grid = grid
        if let pending = GridRuntime.pending {
            GridRuntime.pending = nil
            grid.apply(pending)
        }
    }
}

/// Replace the grid's state with a snapshot (contract 1, NUL-terminated
/// UTF-8 JSON). Any thread; an unreadable snapshot is ignored.
@_cdecl("raum_grid_apply")
public func raum_grid_apply(_ json: UnsafePointer<CChar>?) {
    guard let json, let snapshot = GridSnapshot.decode(String(cString: json)) else { return }
    // Before the hop: output for a session this snapshot brings back (an
    // unparked tab) may arrive before the main thread applies it, and must
    // be buffered rather than dropped as released.
    gridSessions.expect(snapshot.nativeSessionIds)
    let box = UncheckedBox(snapshot)
    onMain {
        guard let grid = GridRuntime.grid else {
            GridRuntime.pending = box.value
            return
        }
        grid.apply(box.value)
    }
}

/// Output bytes for a native-body session. Any thread.
@_cdecl("raum_grid_feed")
public func raum_grid_feed(_ sessionId: UnsafePointer<CChar>?, _ bytes: UnsafePointer<UInt8>?, _ length: Int) {
    guard let sessionId, let bytes, length > 0 else { return }
    let id = String(cString: sessionId)
    guard !id.isEmpty, let session = gridSessions.sessionForOutput(id) else { return }
    session.receive(Data(bytes: bytes, count: length))
}

/// Web overlays over the whole grid, in CSS pixels from the top-left of the
/// snapshot's `bounds`. Same layout as `raum_term_set_overlays`: `holeCount`
/// rectangles of four doubles (x, y, width, height) for opaque web elements,
/// `veilCount` entries of eight (x, y, width, height, r, g, b, a; 0–1) for
/// translucent ones.
@_cdecl("raum_grid_set_overlays")
public func raum_grid_set_overlays(
    _ holes: UnsafePointer<Double>?,
    _ holeCount: Int,
    _ veils: UnsafePointer<Double>?,
    _ veilCount: Int
) {
    let overlays = WebOverlays(holes: holes, holeCount: holeCount, veils: veils, veilCount: veilCount)
    let box = UncheckedBox(overlays)
    onMain {
        GridRuntime.grid?.setOverlays(holes: box.value.holes, veils: box.value.veils)
    }
}

/// Remove the grid and every terminal it hosts.
@_cdecl("raum_grid_destroy")
public func raum_grid_destroy() {
    gridSessions.setFactory(nil)
    onMain {
        GridRuntime.grid?.tearDown()
        GridRuntime.grid = nil
        GridRuntime.callback = nil
        GridRuntime.pending = nil
        gridSessions.removeAll()
    }
}
