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
// Contract 7 (wave 6):
//
//   void raum_grid_search(const char *session_id, const char *query, int direction);
//   void raum_grid_perform(const char *session_id, const char *action);
//
// Contract 8 (wave 6b):
//
//   void raum_grid_seed_begin(const char *session_id, int64_t rows);
//   void raum_grid_seed_end(const char *session_id);
//
// `raum_grid_feed`, `raum_grid_seed_begin` and `raum_grid_seed_end` may be
// called from any thread and never wait for the main thread; everything else
// hops to it. Events (contract 3) are delivered on the main thread; the
// string is valid only during the call.

/// (JSON) — a grid event. Valid only during the call. Main thread.
public typealias RaumGridEventCallback = @convention(c) (UnsafePointer<CChar>) -> Void

/// The one grid and its event sink.
@MainActor
enum GridRuntime {
    static var grid: GridView?
    /// The picture over the webview while the window is out of sight.
    static var cover: WebCover?
    static var callback: RaumGridEventCallback?
    /// A snapshot that arrived before the grid was created.
    static var pending: GridSnapshot?

    static func emit(_ event: GridEvent) {
        guard let callback, let json = event.json else { return }
        json.withCString { callback($0) }
    }

    /// Through the grid's own sink when there is a grid (the same callback
    /// in the app; tests read it there).
    static func emitThroughGrid(_ event: GridEvent) {
        if let grid { grid.emit(event) } else { emit(event) }
    }

    /// The session of a grid terminal: what it types goes out as `input`,
    /// its size as `resize` — except while its terminal swaps surfaces
    /// (contract 8), when the new surface's first sizes are held back.
    nonisolated static func makeSession(_ id: String) -> InMemoryTerminalSession {
        InMemoryTerminalSession(
            write: { data in
                onMain { GridRuntime.emitThroughGrid(.input(sessionId: id, bytes: data)) }
            },
            resize: { viewport in
                let columns = Int(viewport.columns)
                let rows = Int(viewport.rows)
                guard gridSessions.reportResize(id, columns: columns, rows: rows) else {
                    onMain { GridRuntime.grid?.heldResize(session: id, columns: columns, rows: rows) }
                    return
                }
                onMain { GridRuntime.emitThroughGrid(.resize(sessionId: id, cols: columns, rows: rows)) }
            }
        )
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
            GridRuntime.cover?.tearDown()
            GridRuntime.cover = nil
        }
        installEventMonitor()
        gridSessions.setFactory { GridRuntime.makeSession($0) }
        let grid = GridView(emit: { GridRuntime.emit($0) })
        grid.isHidden = true
        // Stay pinned to the top of the content until the next snapshot.
        grid.autoresizingMask = host.isFlipped ? [] : [.minYMargin]
        host.addSubview(grid, positioned: .above, relativeTo: nil)
        GridRuntime.grid = grid
        GridRuntime.cover = WebCover(
            window: nsWindow, page: WebKitPage { [weak grid] in grid?.webView() }, below: grid
        )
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
    guard !id.isEmpty else { return }
    gridSessions.feed(id, Data(bytes: bytes, count: length))
}

/// A seed that replaces a terminal's content follows (contract 8): its bytes
/// through `raum_grid_feed`, then `raum_grid_seed_end`, then the live output
/// held while it was captured. Called right before the seed's first byte;
/// the viewport the user sees now is the one kept. `rows`: the history rows
/// above the screen this seed carries (0 or less: unknown, the terminal
/// keeps its surface); a seed that needs a surface with another scrollback
/// limit gets one, built while its bytes wait. Any thread; returns at once.
@_cdecl("raum_grid_seed_begin")
public func raum_grid_seed_begin(_ sessionId: UnsafePointer<CChar>?, _ rows: Int64) {
    guard let sessionId else { return }
    let id = String(cString: sessionId)
    guard !id.isEmpty else { return }
    switch gridSessions.beginSeed(id, rows: rows) {
    case .ignored, .opened(generation: nil):
        return
    case let .opened(generation?):
        SeedFlow.began(id, generation: generation)
    case let .rebuild(limit):
        onMain {
            if let grid = GridRuntime.grid {
                grid.prepareSurface(session: id, limit: limit)
            } else {
                SeedFlow.replay(id)
            }
        }
        SeedWatchdog.armPreparing(id)
    }
}

/// The seed's last byte was fed (contract 8). Live output fed from now on is
/// held until the viewport has been put back, then delivered in order, so
/// the caller does not wait. Any thread; returns at once.
@_cdecl("raum_grid_seed_end")
public func raum_grid_seed_end(_ sessionId: UnsafePointer<CChar>?) {
    guard let sessionId else { return }
    let id = String(cString: sessionId)
    guard !id.isEmpty, let ended = gridSessions.endSeed(id) else { return }
    SeedFlow.ended(id, generation: ended.generation, session: ended.session, record: ended.record)
}

/// What follows a seed's begin and end, wherever they happen (the C calls,
/// or the replay of a seed that waited for its new surface).
enum SeedFlow {
    static func began(_ id: String, generation: UInt64) {
        onMain { GridRuntime.grid?.seedBegan(session: id, generation: generation) }
        SeedWatchdog.arm(id, generation: generation, phase: .seeding, after: SeedWatchdog.seedingTimeout)
    }

    /// Wait (off the main thread) until Ghostty has parsed the seed, then
    /// put the viewport back on the main thread.
    static func ended(_ id: String, generation: UInt64, session: InMemoryTerminalSession?, record: SeedRecord?) {
        SeedWatchdog.arm(id, generation: generation, phase: .settling, after: SeedWatchdog.settlingTimeout)
        let box = UncheckedBox((session, record))
        DispatchQueue.global(qos: .userInitiated).async {
            box.value.0?.waitForPendingOutput()
            let record = box.value.1
            onMain {
                if let grid = GridRuntime.grid {
                    grid.seedParsed(session: id, generation: generation, record: record)
                } else {
                    gridSessions.settleSeed(id, generation: generation)
                }
            }
        }
    }

    /// The surface a queued seed waited for is ready (or will not be):
    /// replay what was queued.
    static func replay(_ id: String) {
        for event in gridSessions.replayPrepared(id) {
            switch event {
            case let .began(generation):
                began(id, generation: generation)
            case let .ended(generation, session, record):
                ended(id, generation: generation, session: session, record: record)
            }
        }
    }
}

/// Gives up a seed window that never ended or never settled, so a terminal
/// is never left frozen or its output held.
enum SeedWatchdog {
    /// From `raum_grid_seed_begin` to `raum_grid_seed_end` (the seed's bytes
    /// only; the capture happens before the begin).
    static let seedingTimeout: TimeInterval = 10
    /// From `raum_grid_seed_end` to the viewport put back (parsing plus one
    /// main-thread turn; Ghostty itself ends synchronized output after ~1 s).
    static let settlingTimeout: TimeInterval = 3

    /// From the begin of a seed that needs a new surface to the surface
    /// being ready (the grid gives up waiting for its size after 0.4 s).
    static let preparingTimeout: TimeInterval = 5

    /// A queued seed that the grid never released is replayed anyway.
    static func armPreparing(_ id: String) {
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + preparingTimeout) {
            guard gridSessions.isPreparing(id) else { return }
            NSLog("%@", "RaumTerm: gave up preparing a surface for \(id)")
            onMain { SeedFlow.replay(id) }
        }
    }

    static func arm(_ id: String, generation: UInt64, phase: SeedGate.Phase, after delay: TimeInterval) {
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + delay) {
            guard gridSessions.seedIsCurrent(id, generation: generation, phase: phase),
                  gridSessions.abandonSeed(id, generation: generation)
            else { return }
            NSLog("%@", "RaumTerm: gave up the seed of \(id) (\(phase))")
            onMain { GridRuntime.grid?.seedAbandoned(session: id, generation: generation) }
        }
    }
}

/// Web overlays over the whole grid, in CSS pixels from the top-left of the
/// snapshot's `bounds`: `holeCount` entries of nine doubles (x, y, width,
/// height, the top-left, top-right, bottom-right and bottom-left corner
/// radii, and the overlay's id) for opaque web elements, `veilCount` entries of nine (x, y,
/// width, height, r, g, b, a; 0–1; fades: 1 or 0) for translucent ones (`WebOverlays`).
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
        GridRuntime.cover?.tearDown()
        GridRuntime.cover = nil
        GridRuntime.callback = nil
        GridRuntime.pending = nil
        gridSessions.removeAll()
    }
}

/// Search inside one terminal (contract 7). `query` NULL or "" ends the
/// search and clears its highlights. `direction`: 0 starts a new search at
/// the newest match, 1 steps to the next (older) match, -1 to the previous
/// (newer) one, wrapping past either end; a selected match is scrolled into
/// view. The answer comes back as a `search-result` event naming `query`
/// ("" for NULL), and again whenever the count changes while output
/// arrives. Any thread.
@_cdecl("raum_grid_search")
public func raum_grid_search(_ sessionId: UnsafePointer<CChar>?, _ query: UnsafePointer<CChar>?, _ direction: Int32) {
    guard let sessionId else { return }
    let id = String(cString: sessionId)
    let text = query.map { String(cString: $0) }
    guard !id.isEmpty else { return }
    onMain {
        guard let grid = GridRuntime.grid else {
            GridRuntime.emit(.searchResult(sessionId: id, query: text ?? "", total: 0, index: -1))
            return
        }
        grid.search(session: id, query: text, direction: direction)
    }
}

/// Run an action on one terminal (contract 7): "copy", "paste",
/// "select-all", "clear", "scroll-to-bottom" or "scroll-to-top"; and the
/// keyboard hand-off "focus" (that terminal takes the keyboard, if shown) and
/// "blur" (a grid terminal gives it to the webview); and "rename" (the tab
/// showing the session edits its label in place, contract 9); and
/// "reference-copied" (a tip flashes under the link button of the pane
/// showing the session). Anything else, or a session without a
/// terminal, does nothing. Any thread.
@_cdecl("raum_grid_perform")
public func raum_grid_perform(_ sessionId: UnsafePointer<CChar>?, _ action: UnsafePointer<CChar>?) {
    guard let sessionId, let action else { return }
    let id = String(cString: sessionId)
    let name = String(cString: action)
    onMain { GridRuntime.grid?.perform(session: id, action: name) }
}
