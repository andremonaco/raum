import AppKit

// Small helpers shared across the native grid (`Grid*.swift`).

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

/// A translucent web layer over the grid (a dialog's dim backdrop): its box,
/// top-left origin, and its color. `fades`: the web fades it in and out
/// (`--overlay-fade`), so its tint does too; otherwise it comes and goes at
/// once, like the web's.
struct WebVeil {
    var rect: NSRect
    var color: CGColor
    var fades = false
}

/// Web overlays as `raum_grid_set_overlays` receives them: `holeCount`
/// entries of nine doubles (x, y, width, height, the top-left, top-right,
/// bottom-right and bottom-left corner radii, and the overlay's id) where an
/// opaque web element covers the grid, and `veilCount` entries of nine doubles (x, y,
/// width, height, red, green, blue, alpha; colors 0–1; and 1 when the web
/// fades it in and out, else 0) where a translucent one does. CSS pixels from
/// the top-left of the grid's bounds.
struct WebOverlays {
    var holes: [WebHole] = []
    var veils: [WebVeil] = []

    init(
        holes: UnsafePointer<Double>?,
        holeCount: Int,
        veils: UnsafePointer<Double>?,
        veilCount: Int
    ) {
        if let holes, holeCount > 0 {
            for index in 0 ..< holeCount {
                let base = index * 9
                let id = holes[base + 8]
                self.holes.append(WebHole(
                    rect: NSRect(
                        x: holes[base], y: holes[base + 1],
                        width: holes[base + 2], height: holes[base + 3]
                    ),
                    radii: CornerRadii(
                        topLeft: holes[base + 4], topRight: holes[base + 5],
                        bottomRight: holes[base + 6], bottomLeft: holes[base + 7]
                    ),
                    id: id.isFinite && id >= 1 && id < Double(Int.max) ? Int(id) : 0
                ))
            }
        }
        if let veils, veilCount > 0 {
            for index in 0 ..< veilCount {
                let base = index * 9
                self.veils.append(WebVeil(
                    rect: NSRect(
                        x: veils[base], y: veils[base + 1],
                        width: veils[base + 2], height: veils[base + 3]
                    ),
                    color: CGColor(
                        srgbRed: veils[base + 4], green: veils[base + 5],
                        blue: veils[base + 6], alpha: veils[base + 7]
                    ),
                    fades: veils[base + 8] == 1
                ))
            }
        }
    }
}
