import AppKit

/// A native view that lets the web UI show through parts of it.
///
/// The native views sit above the webview, so a web menu, dialog or tooltip
/// that should cover them would be hidden behind them. The frontend reports
/// the rectangles such overlays occupy; this view stops drawing there (a layer
/// mask) and stops taking clicks there (`hitTest`), so the overlay is both
/// visible and usable while the rest stays live. Used per terminal pane and,
/// as the root of the native grid, for the whole grid.
///
/// Must not be flipped: the overlay rectangles are converted from the web's
/// top-left origin to AppKit's bottom-left one here.
@MainActor
class CutoutView: NSView {
    /// Cut-outs in this view's coordinates (origin bottom-left).
    private var holes: [NSRect] = []
    /// Translucent web layers (a dialog's dim backdrop) over the view, drawn
    /// here as tints so the content stays visible, dimmed, behind them.
    private var veilLayers: [CALayer] = []
    private var veilRects: [NSRect] = []
    /// The same overlays as given, top-left origin, so they can be re-derived
    /// when this view changes height.
    private var topLeftHoles: [NSRect] = []
    private var topLeftVeils: [(rect: NSRect, color: CGColor)] = []
    private let tintHost = CALayer()

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        tintHost.zPosition = 1000
        layer?.addSublayer(tintHost)
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    private func flipped(_ rect: NSRect) -> NSRect {
        NSRect(x: rect.minX, y: bounds.height - rect.minY - rect.height,
               width: rect.width, height: rect.height)
    }

    var hasOverlays: Bool { !holes.isEmpty || !veilRects.isEmpty }

    /// `rects` come from web layout: origin top-left of this view.
    func setOverlays(holes topLeftHoles: [NSRect], veils: [(rect: NSRect, color: CGColor)]) {
        self.topLeftHoles = topLeftHoles
        topLeftVeils = veils
        holes = topLeftHoles.map(flipped)
        veilRects = veils.map { flipped($0.rect) }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for old in veilLayers { old.removeFromSuperlayer() }
        veilLayers = zip(veilRects, veils).map { rect, veil in
            let tint = CALayer()
            tint.frame = rect
            tint.backgroundColor = veil.color
            tintHost.addSublayer(tint)
            return tint
        }
        // Subview layers are added after `tintHost`; keep the tints on top.
        if let layer, tintHost.superlayer === layer {
            tintHost.removeFromSuperlayer()
            layer.addSublayer(tintHost)
        }
        applyMask()
        CATransaction.commit()
    }

    override func layout() {
        super.layout()
        tintHost.frame = bounds
        applyMask()
    }

    override func setFrameSize(_ newSize: NSSize) {
        let heightChanged = newSize.height != frame.size.height
        super.setFrameSize(newSize)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        tintHost.frame = bounds
        CATransaction.commit()
        if heightChanged, !topLeftHoles.isEmpty || !topLeftVeils.isEmpty {
            // The web origin is the top-left: a new height moves every overlay.
            setOverlays(holes: topLeftHoles, veils: topLeftVeils)
        } else {
            applyMask()
        }
    }

    /// The visible region is the bounds minus the *union* of the cut-outs.
    /// Built as non-overlapping rectangles, because any fill rule applied to
    /// overlapping holes turns the overlap back into a visible patch.
    private func applyMask() {
        guard !holes.isEmpty else {
            layer?.mask = nil
            return
        }
        var xs: Set<CGFloat> = [bounds.minX, bounds.maxX]
        var ys: Set<CGFloat> = [bounds.minY, bounds.maxY]
        for hole in holes {
            let clipped = hole.intersection(bounds)
            guard !clipped.isNull, !clipped.isEmpty else { continue }
            xs.formUnion([clipped.minX, clipped.maxX])
            ys.formUnion([clipped.minY, clipped.maxY])
        }
        let sortedX = xs.sorted()
        let sortedY = ys.sorted()
        let path = CGMutablePath()
        for (y0, y1) in zip(sortedY, sortedY.dropFirst()) {
            for (x0, x1) in zip(sortedX, sortedX.dropFirst()) {
                let cell = NSRect(x: x0, y: y0, width: x1 - x0, height: y1 - y0)
                let center = NSPoint(x: cell.midX, y: cell.midY)
                if !holes.contains(where: { $0.contains(center) }) {
                    path.addRect(cell)
                }
            }
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let mask = CAShapeLayer()
        mask.frame = bounds
        mask.path = path
        layer?.mask = mask
        CATransaction.commit()
    }

    /// Whether `point` (in this view's coordinates) lies under a web overlay.
    func isUnderOverlay(_ local: NSPoint) -> Bool {
        holes.contains(where: { $0.contains(local) })
            || veilRects.contains(where: { $0.contains(local) })
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        let local = convert(point, from: superview)
        // Under a cut-out or a veil the click belongs to the web overlay.
        if isUnderOverlay(local) {
            return nil
        }
        return super.hitTest(point)
    }
}
