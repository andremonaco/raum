import AppKit
import GhosttyTerminal

// Per-pane C ABI between raum's Rust backend and the native terminal views.
//
// Every pane is identified by a `UInt64` the backend chooses. Output bytes
// (what tmux says the program wrote) come in through `raum_term_feed` from any
// thread; everything that touches a view hops to the main thread. Input the
// user types and grid-size changes go back out through the two callbacks
// given at creation.
//
// The native grid (`GridABI.swift`) supersedes this API; it stays until its
// last caller is gone. Shared pieces live in `CutoutView.swift`,
// `Appearance.swift`, `EventMonitor.swift` and `Support.swift`.

/// (pane id, bytes, length) — the user typed, pasted, or the terminal replied
/// to a query. The pointer is only valid during the call.
public typealias RaumTermInputCallback = @convention(c) (UInt64, UnsafePointer<UInt8>?, Int) -> Void
/// (pane id, columns, rows) — the view's grid changed size.
public typealias RaumTermResizeCallback = @convention(c) (UInt64, UInt16, UInt16) -> Void
/// (pane id, JSON) — something the web UI owns happened inside a native view:
/// an app shortcut was pressed or the pane was double-clicked. The string is
/// only valid during the call.
public typealias RaumTermEventCallback = @convention(c) (UInt64, UnsafePointer<CChar>) -> Void

@MainActor
private final class Pane {
    let container: CutoutView
    let view: TerminalView
    let controller: TerminalController
    let session: InMemoryTerminalSession
    /// Pending "the pane stopped moving, fit the grid now" — see `place`.
    var settle: DispatchWorkItem?

    init(
        container: CutoutView,
        view: TerminalView,
        controller: TerminalController,
        session: InMemoryTerminalSession
    ) {
        self.container = container
        self.view = view
        self.controller = controller
        self.session = session
    }
}

/// Sessions by pane id, reachable from any thread so `raum_term_feed` never
/// waits on the main thread to hand bytes to the terminal.
private final class SessionRegistry: @unchecked Sendable {
    private let lock = NSLock()
    private var sessions: [UInt64: InMemoryTerminalSession] = [:]

    func set(_ id: UInt64, _ session: InMemoryTerminalSession?) {
        lock.lock()
        defer { lock.unlock() }
        sessions[id] = session
    }

    func get(_ id: UInt64) -> InMemoryTerminalSession? {
        lock.lock()
        defer { lock.unlock() }
        return sessions[id]
    }
}

private let registry = SessionRegistry()
@MainActor private var panes: [UInt64: Pane] = [:]
@MainActor private var eventCallback: RaumTermEventCallback?

/// The pane whose view contains `view` (the view itself or a descendant).
@MainActor
func paneID(containing view: NSView?) -> UInt64? {
    var current = view
    while let candidate = current {
        if let match = panes.first(where: {
            $0.value.view === candidate || $0.value.container === candidate
        }) {
            return match.key
        }
        current = candidate.superview
    }
    return nil
}

@MainActor
func emit(_ id: UInt64, _ payload: [String: Any]) {
    guard let callback = eventCallback,
          let data = try? JSONSerialization.data(withJSONObject: payload),
          let json = String(data: data, encoding: .utf8)
    else { return }
    json.withCString { callback(id, $0) }
}

/// Move a pane to `rect` without resizing its terminal grid, and fit the grid
/// once the rectangle has stopped changing.
///
/// The web layout animates panes (maximize, restore, splits, the sidebar).
/// Refitting on every frame of that makes the program repaint at a dozen
/// intermediate sizes — text jumps, vanishes and comes back. And letting the
/// terminal view stretch with its container makes the last frame scale like an
/// image, so text balloons mid-animation. Instead the terminal keeps its size,
/// pinned to the pane's top-left corner, while the container (which clips it)
/// follows the animation; a growing pane reveals terminal background, a
/// shrinking one crops. One fit and one repaint happen at the end.
@MainActor
private func place(_ pane: Pane, at rect: NSRect, fitNow: Bool = false) {
    pane.container.frame = rect
    let size = pane.view.frame.size
    // Top-left pinned; AppKit's origin is bottom-left.
    pane.view.frame.origin = NSPoint(x: 0, y: rect.height - size.height)

    pane.settle?.cancel()
    let fit = DispatchWorkItem { [weak pane] in
        MainActor.assumeIsolated {
            guard let pane else { return }
            pane.settle = nil
            pane.view.frame = pane.container.bounds
            pane.view.fitToSize()
        }
    }
    if fitNow {
        fit.perform()
    } else {
        pane.settle = fit
        DispatchQueue.main.asyncAfter(deadline: .now() + settleDelay, execute: fit)
    }
}

/// Create a terminal view over the given rectangle of `window`'s content.
/// `appearance` is the JSON described on `Appearance`, or null for defaults.
@_cdecl("raum_term_create")
public func raum_term_create(
    _ window: UnsafeMutableRawPointer,
    _ id: UInt64,
    _ x: Double,
    _ y: Double,
    _ width: Double,
    _ height: Double,
    _ appearance: UnsafePointer<CChar>?,
    _ input: RaumTermInputCallback,
    _ resize: RaumTermResizeCallback,
    _ event: RaumTermEventCallback
) {
    let windowAddress = UInt(bitPattern: window)
    let look = Appearance.parse(appearance)
    onMain {
        guard panes[id] == nil,
              let pointer = UnsafeMutableRawPointer(bitPattern: windowAddress)
        else { return }
        let nsWindow = Unmanaged<NSWindow>.fromOpaque(pointer).takeUnretainedValue()
        guard let host = nsWindow.contentView else { return }
        eventCallback = event
        installEventMonitor()

        let session = InMemoryTerminalSession(
            write: { data in
                data.withUnsafeBytes { raw in
                    input(id, raw.bindMemory(to: UInt8.self).baseAddress, raw.count)
                }
            },
            resize: { viewport in
                resize(id, viewport.columns, viewport.rows)
            }
        )
        let controller = TerminalController()
        controller.setTerminalConfiguration(look.configuration())
        let container = CutoutView(frame: webFrame(in: host, x: x, y: y, width: width, height: height))
        let view = TerminalView(frame: container.bounds)
        view.configuration = TerminalSurfaceOptions(backend: .inMemory(session))
        view.controller = controller
        container.addSubview(view)
        // Above the webview: the terminal covers its pane's rectangle.
        host.addSubview(container, positioned: .above, relativeTo: nil)
        view.fitToSize()

        panes[id] = Pane(container: container, view: view, controller: controller, session: session)
        registry.set(id, session)
    }
}

/// Bytes the program wrote. Safe to call from any thread.
@_cdecl("raum_term_feed")
public func raum_term_feed(_ id: UInt64, _ bytes: UnsafePointer<UInt8>?, _ length: Int) {
    guard let bytes, length > 0, let session = registry.get(id) else { return }
    session.receive(Data(bytes: bytes, count: length))
}

@_cdecl("raum_term_set_frame")
public func raum_term_set_frame(_ id: UInt64, _ x: Double, _ y: Double, _ width: Double, _ height: Double) {
    onMain {
        guard let pane = panes[id], let host = pane.container.superview else { return }
        place(pane, at: webFrame(in: host, x: x, y: y, width: width, height: height))
    }
}

/// Animate a pane to a new rectangle natively, on the given duration and
/// cubic-bezier curve — the same ones the web frame around it is using.
///
/// Following the web layout sample by sample from another process can only
/// ever trail it. Given the destination up front, AppKit runs the motion
/// itself at display rate. The terminal is refitted exactly once, at the end
/// that keeps the motion clean: a pane that grows is fitted to its final size
/// first, so the widening frame reveals content that is already laid out; a
/// pane that shrinks keeps its content and is cropped, then fitted when it
/// lands.
@_cdecl("raum_term_animate_frame")
public func raum_term_animate_frame(
    _ id: UInt64,
    _ x: Double,
    _ y: Double,
    _ width: Double,
    _ height: Double,
    _ duration: Double,
    _ c1x: Float,
    _ c1y: Float,
    _ c2x: Float,
    _ c2y: Float
) {
    onMain {
        guard let pane = panes[id], let host = pane.container.superview else { return }
        let target = webFrame(in: host, x: x, y: y, width: width, height: height)
        let current = pane.container.frame
        pane.settle?.cancel()
        pane.settle = nil

        let grows = target.width >= current.width && target.height >= current.height
        if grows {
            // Lay the terminal out at its final size now, still pinned to the
            // top-left of the (smaller) container that is about to grow.
            pane.view.frame = NSRect(
                x: 0, y: current.height - target.height,
                width: target.width, height: target.height
            )
            pane.view.fitToSize()
        }
        let viewSize = pane.view.frame.size
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = max(0, duration)
            context.timingFunction = CAMediaTimingFunction(controlPoints: c1x, c1y, c2x, c2y)
            context.allowsImplicitAnimation = true
            pane.container.animator().frame = target
            pane.view.animator().setFrameOrigin(
                NSPoint(x: 0, y: target.height - viewSize.height))
        }, completionHandler: {
            MainActor.assumeIsolated {
                guard let pane = panes[id] else { return }
                // Lands on the destination exactly, and fits if it has not.
                place(pane, at: target, fitNow: true)
            }
        })
    }
}

/// Hide or show the view without tearing down its terminal state.
@_cdecl("raum_term_set_visible")
public func raum_term_set_visible(_ id: UInt64, _ visible: Bool) {
    onMain {
        guard let pane = panes[id] else { return }
        pane.container.isHidden = !visible
        // Shown again: whatever moved while it was hidden is final by now.
        if visible, pane.settle != nil {
            place(pane, at: pane.container.frame, fitNow: true)
        }
    }
}

/// Give the view keyboard focus.
@_cdecl("raum_term_focus")
public func raum_term_focus(_ id: UInt64) {
    onMain {
        guard let view = panes[id]?.view else { return }
        view.window?.makeFirstResponder(view)
    }
}

@_cdecl("raum_term_destroy")
public func raum_term_destroy(_ id: UInt64) {
    registry.set(id, nil)
    onMain {
        guard let pane = panes.removeValue(forKey: id) else { return }
        pane.settle?.cancel()
        pane.container.removeFromSuperview()
    }
}

/// Apply a new appearance (font size, colors) to a live pane.
@_cdecl("raum_term_configure")
public func raum_term_configure(_ id: UInt64, _ appearance: UnsafePointer<CChar>?) {
    let look = Appearance.parse(appearance)
    onMain {
        guard let pane = panes[id] else { return }
        pane.controller.setTerminalConfiguration(look.configuration())
        pane.view.fitToSize()
    }
}

/// Replace the pane's overlays, all in CSS pixels from the pane's top-left.
/// `holes`: `holeCount` rectangles of four doubles (x, y, width, height) where
/// an opaque web element covers the pane. `veils`: `veilCount` entries of
/// eight doubles (x, y, width, height, red, green, blue, alpha; colors 0–1)
/// where a translucent one does.
@_cdecl("raum_term_set_overlays")
public func raum_term_set_overlays(
    _ id: UInt64,
    _ holes: UnsafePointer<Double>?,
    _ holeCount: Int,
    _ veils: UnsafePointer<Double>?,
    _ veilCount: Int
) {
    let overlays = WebOverlays(holes: holes, holeCount: holeCount, veils: veils, veilCount: veilCount)
    let payload = UncheckedBox(overlays)
    onMain {
        panes[id]?.container.setOverlays(holes: payload.value.holes, veils: payload.value.veils)
    }
}
