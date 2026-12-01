import AppKit

// Small helpers shared by the per-pane terminals (`PaneTerminals.swift`) and
// the native grid (`Grid*.swift`).

/// Run `body` on the main thread: inline when already there (so input keeps
/// its order and latency), otherwise on the next main-queue turn.
func onMain(_ body: @escaping @MainActor () -> Void) {
    if Thread.isMainThread {
        MainActor.assumeIsolated { body() }
    } else {
        DispatchQueue.main.async { MainActor.assumeIsolated { body() } }
    }
}

/// Carries values that are only ever touched on the main thread across the hop.
struct UncheckedBox<Value>: @unchecked Sendable {
    let value: Value
    init(_ value: Value) { self.value = value }
}

/// Web layout rectangles have their origin at the top-left of the window's
/// content; AppKit's is bottom-left unless the host view is flipped.
@MainActor
func webFrame(in host: NSView, x: Double, y: Double, width: Double, height: Double) -> NSRect {
    let top = host.isFlipped ? y : Double(host.bounds.height) - y - height
    return NSRect(x: x, y: top, width: max(1, width), height: max(1, height))
}

/// How long a terminal's rectangle must hold still before its grid is refitted.
let settleDelay: TimeInterval = 0.12

/// Web overlays as the C callers pass them: `holeCount` rectangles of four
/// doubles (x, y, width, height) where an opaque web element covers the view,
/// and `veilCount` entries of eight doubles (x, y, width, height, red, green,
/// blue, alpha; colors 0–1) where a translucent one does. CSS pixels from the
/// view's top-left.
struct WebOverlays {
    var holes: [NSRect] = []
    var veils: [(rect: NSRect, color: CGColor)] = []

    init(
        holes: UnsafePointer<Double>?,
        holeCount: Int,
        veils: UnsafePointer<Double>?,
        veilCount: Int
    ) {
        if let holes, holeCount > 0 {
            for index in 0 ..< holeCount {
                let base = index * 4
                self.holes.append(NSRect(
                    x: holes[base], y: holes[base + 1], width: holes[base + 2], height: holes[base + 3]
                ))
            }
        }
        if let veils, veilCount > 0 {
            for index in 0 ..< veilCount {
                let base = index * 8
                self.veils.append((
                    rect: NSRect(
                        x: veils[base], y: veils[base + 1],
                        width: veils[base + 2], height: veils[base + 3]
                    ),
                    color: CGColor(
                        srgbRed: veils[base + 4], green: veils[base + 5],
                        blue: veils[base + 6], alpha: veils[base + 7]
                    )
                ))
            }
        }
    }
}
