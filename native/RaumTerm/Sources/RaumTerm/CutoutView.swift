import AppKit

/// The radii a web overlay rounds its corners with, named as they look on
/// screen (top is up in either coordinate system).
struct CornerRadii: Equatable {
    var topLeft: CGFloat = 0
    var topRight: CGFloat = 0
    var bottomRight: CGFloat = 0
    var bottomLeft: CGFloat = 0

    static let zero = CornerRadii()
}

/// An opaque web element over the grid: its box and its rounded corners. The
/// grid is cut out inside the rounded box only, so a rounded menu or toast
/// keeps the terminal behind its corners instead of showing the empty canvas
/// there.
struct WebHole: Equatable {
    var rect: NSRect
    var radii: CornerRadii = .zero
    /// Which overlay this is, the same from one scan to the next (0: none
    /// given). An id that appears or goes away is an overlay opening or
    /// closing, which the grid fades; the same id with a new box is the same
    /// overlay moving or growing, which it follows at once.
    var id: Int = 0

    /// The rounded box, in a y-up (AppKit) coordinate system.
    var path: CGPath {
        let limit = max(0, min(rect.width, rect.height) / 2)
        func clamp(_ radius: CGFloat) -> CGFloat { min(max(radius, 0), limit) }
        let path = CGMutablePath()
        path.move(to: NSPoint(x: rect.minX + clamp(radii.topLeft), y: rect.maxY))
        path.addArc(
            tangent1End: NSPoint(x: rect.maxX, y: rect.maxY),
            tangent2End: NSPoint(x: rect.maxX, y: rect.minY), radius: clamp(radii.topRight)
        )
        path.addArc(
            tangent1End: NSPoint(x: rect.maxX, y: rect.minY),
            tangent2End: NSPoint(x: rect.minX, y: rect.minY), radius: clamp(radii.bottomRight)
        )
        path.addArc(
            tangent1End: NSPoint(x: rect.minX, y: rect.minY),
            tangent2End: NSPoint(x: rect.minX, y: rect.maxY), radius: clamp(radii.bottomLeft)
        )
        path.addArc(
            tangent1End: NSPoint(x: rect.minX, y: rect.maxY),
            tangent2End: NSPoint(x: rect.maxX, y: rect.maxY), radius: clamp(radii.topLeft)
        )
        path.closeSubpath()
        return path
    }

    /// One rounded corner: the point of the box, the arc's center, and the
    /// angles (counterclockwise, y up) of the arc that bounds the part of the
    /// box outside the rounding. Nil for a square corner.
    struct Corner {
        var tip: NSPoint
        var center: NSPoint
        var radius: CGFloat
        var startAngle: CGFloat
        var endAngle: CGFloat
        /// The square at the corner the rounding cuts into.
        var square: NSRect
    }

    /// The rounded corners, in a y-up (AppKit) coordinate system. A radius
    /// is at most half the box's shorter side.
    var corners: [Corner] {
        let limit = max(0, min(rect.width, rect.height) / 2)
        func corner(_ radius: CGFloat, tip: NSPoint, dx: CGFloat, dy: CGFloat, from: CGFloat) -> Corner? {
            let r = min(max(radius, 0), limit)
            guard r > 0 else { return nil }
            return Corner(
                tip: tip,
                center: NSPoint(x: tip.x + dx * r, y: tip.y + dy * r),
                radius: r,
                startAngle: from,
                endAngle: from + .pi / 2,
                square: NSRect(
                    x: dx > 0 ? tip.x : tip.x - r, y: dy > 0 ? tip.y : tip.y - r, width: r, height: r
                )
            )
        }
        let (top, bottom, left, right) = (rect.maxY, rect.minY, rect.minX, rect.maxX)
        return [
            corner(radii.topLeft, tip: NSPoint(x: left, y: top), dx: 1, dy: -1, from: .pi / 2),
            corner(radii.topRight, tip: NSPoint(x: right, y: top), dx: -1, dy: -1, from: 0),
            corner(radii.bottomRight, tip: NSPoint(x: right, y: bottom), dx: -1, dy: 1, from: .pi * 1.5),
            corner(radii.bottomLeft, tip: NSPoint(x: left, y: bottom), dx: 1, dy: 1, from: .pi),
        ].compactMap { $0 }
    }

    /// Whether `point` (same y-up coordinates) is inside the rounded box.
    func contains(_ point: NSPoint) -> Bool {
        guard rect.contains(point) else { return false }
        return !corners.contains { corner in
            corner.square.contains(point)
                && hypot(point.x - corner.center.x, point.y - corner.center.y) > corner.radius
        }
    }
}

/// A cut-out on its way in or out: the terminals fade out of an opening
/// overlay's place, or back into a closing one's, on the overlay's clock.
/// The overlay itself fades on the web at the same time, so the two cross
/// over instead of the empty canvas showing between them.
@MainActor
final class OverlayFade {
    enum Direction { case opening, closing }

    let id: Int
    let direction: Direction
    /// Top-left origin, as the web gave it; an opening one follows its
    /// overlay as it moves.
    var hole: WebHole
    let start: CFTimeInterval
    let timing: MotionTiming
    /// The terminals' opacity in the cut-out when it began: 1 (opening) or
    /// 0 (closing), or wherever a fade it reversed had got to.
    let from: Float
    /// The cut-out's region of the mask, its opacity the terminals'.
    let layer = CAShapeLayer()

    init(id: Int, direction: Direction, hole: WebHole, start: CFTimeInterval, timing: MotionTiming, from: Float) {
        self.id = id
        self.direction = direction
        self.hole = hole
        self.start = start
        self.timing = timing
        self.from = from
    }

    /// Where the terminals' opacity ends: gone from an opening overlay,
    /// back over a closing one.
    var to: Float { direction == .opening ? 0 : 1 }
    var end: CFTimeInterval { start + timing.duration }

    /// The terminals' opacity in the cut-out at `now`.
    func value(at now: CFTimeInterval) -> Float {
        to + (from - to) * Float(timing.remaining(at: now - start))
    }
}

/// A native view that lets the web UI show through parts of it.
///
/// The native views sit above the webview, so a web menu, dialog or tooltip
/// that should cover them would be hidden behind them. The frontend reports
/// the rounded boxes such overlays occupy; this view stops drawing there (a
/// layer mask) and stops taking clicks there (`hitTest`), so the overlay is
/// both visible and usable while the rest stays live. The native grid's root view
/// (`GridView`) is one, so overlays apply to the whole grid.
///
/// An overlay that opens or closes (its id comes or goes) does not cut in or
/// out at once: the terminals fade out of its place, or back into it, over
/// `overlayFade` (`OverlayFade`), while the web fades the overlay itself.
/// A closing overlay takes no clicks any more.
///
/// Must not be flipped: the overlay rectangles are converted from the web's
/// top-left origin to AppKit's bottom-left one here.
@MainActor
class CutoutView: NSView {
    /// Cut-outs in this view's coordinates (origin bottom-left).
    private var holes: [WebHole] = []
    /// Translucent web layers (a dialog's dim backdrop) over the view, drawn
    /// here as tints so the content stays visible, dimmed, behind them.
    /// One that fades (`WebVeil.fades`) comes and goes over `overlayFade`,
    /// with the web's backdrop; a tint that held on while the backdrop faded
    /// would leave the panes dimmed on a canvas that is already clearing.
    private var veilLayers: [CALayer] = []
    private var veilRects: [NSRect] = []
    /// Tints of veils that are gone, fading out.
    private(set) var leavingVeils: [CALayer] = []
    /// The same overlays as given, top-left origin, so they can be re-derived
    /// when this view changes height.
    private var topLeftHoles: [WebHole] = []
    private var topLeftVeils: [WebVeil] = []
    private let tintHost = CALayer()
    /// Keeps the tints to `paintedRegion`.
    private let tintMask = CAShapeLayer()
    /// The mask: what stays drawn at full strength (`baseMask`), and one layer
    /// per cut-out fading in or out.
    private let mask = CALayer()
    private let baseMask = CAShapeLayer()
    private(set) var overlayFades: [OverlayFade] = []

    /// How an overlay's cut-out opens and closes; no time: at once. The grid
    /// takes the web's (`PaneMotion.overlay`), none under reduced motion.
    var overlayFade: MotionTiming {
        MotionTiming(duration: 0, curve: PaneMotion.easeOut)
    }

    /// What this view itself paints, in its coordinates; nil: all of it. A
    /// veil tints only there: where the view is transparent the web shows
    /// through with its backdrop already on it, and a tint on top would dim
    /// that part twice.
    var paintedRegion: CGPath? { nil }

    /// Fit the tints to `paintedRegion` as it is now.
    func updateTintMask() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        guard !(veilLayers.isEmpty && leavingVeils.isEmpty), let region = paintedRegion else {
            tintHost.mask = nil
            return
        }
        tintMask.frame = tintHost.bounds
        tintMask.path = region
        if tintHost.mask !== tintMask { tintHost.mask = tintMask }
    }

    /// The region the veils tint; nil: wherever they lie (tests).
    var tintMaskPath: CGPath? {
        tintHost.mask === tintMask ? tintMask.path : nil
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        tintHost.zPosition = 1000
        layer?.addSublayer(tintHost)
        mask.addSublayer(baseMask)
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    private func flipped(_ rect: NSRect) -> NSRect {
        NSRect(x: rect.minX, y: bounds.height - rect.minY - rect.height,
               width: rect.width, height: rect.height)
    }

    private func flipped(_ hole: WebHole) -> WebHole {
        WebHole(rect: flipped(hole.rect), radii: hole.radii, id: hole.id)
    }

    /// `rects` come from web layout: origin top-left of this view.
    func setOverlays(holes topLeftHoles: [WebHole], veils: [WebVeil]) {
        let previous = self.topLeftHoles
        self.topLeftHoles = topLeftHoles
        topLeftVeils = veils
        holes = topLeftHoles.map(flipped)
        veilRects = veils.map { flipped($0.rect) }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        applyVeils(veils)
        // Subview layers are added after `tintHost`; keep the tints on top.
        if let layer, tintHost.superlayer === layer {
            tintHost.removeFromSuperlayer()
            layer.addSublayer(tintHost)
        }
        fadeOverlays(from: previous, to: topLeftHoles)
        applyMask()
        updateTintMask()
        CATransaction.commit()
    }

    private static let veilFades = "raum.veil.fades"

    /// One tint per veil. A veil that was there keeps its tint (the same
    /// color; its box may have moved), a new one gets one, and the tint of
    /// one that is gone leaves — over `overlayFade` when the veil fades.
    private func applyVeils(_ veils: [WebVeil]) {
        let timing = overlayFade
        var free = veilLayers
        veilLayers = zip(veilRects, veils).map { rect, veil in
            let tint: CALayer
            if let index = free.firstIndex(where: { $0.backgroundColor == veil.color }) {
                tint = free.remove(at: index)
            } else if let index = leavingVeils.firstIndex(where: { $0.backgroundColor == veil.color }) {
                // Back while it was fading out: turn around from where it is.
                tint = leavingVeils.remove(at: index)
                fade(tint, to: 1, timing: veil.fades ? timing : nil)
            } else {
                tint = CALayer()
                tint.backgroundColor = veil.color
                tintHost.addSublayer(tint)
                if veil.fades, timing.duration > 0 {
                    tint.opacity = 0
                    fade(tint, to: 1, timing: timing)
                }
            }
            tint.frame = rect
            tint.setValue(veil.fades, forKey: Self.veilFades)
            return tint
        }
        for old in free {
            guard timing.duration > 0, old.value(forKey: Self.veilFades) as? Bool == true else {
                old.removeFromSuperlayer()
                continue
            }
            leavingVeils.append(old)
            fade(old, to: 0, timing: timing)
            DispatchQueue.main.asyncAfter(deadline: .now() + timing.duration + 0.02) { [weak self, weak old] in
                guard let self, let old else { return }
                self.dropLeavingVeil(old)
            }
        }
    }

    /// Take a tint to `opacity` from where it shows now; no timing: at once.
    private func fade(_ tint: CALayer, to opacity: Float, timing: MotionTiming?) {
        let from = tint.presentation()?.opacity ?? tint.opacity
        tint.removeAnimation(forKey: "veil-fade")
        tint.opacity = opacity
        guard let timing, timing.duration > 0, from != opacity else { return }
        let animation = CABasicAnimation(keyPath: "opacity")
        animation.fromValue = from
        animation.toValue = opacity
        animation.duration = timing.duration
        animation.timingFunction = MotionLayers.timingFunction(timing.curve)
        tint.add(animation, forKey: "veil-fade")
    }

    /// A tint that has faded out goes, unless its veil came back meanwhile.
    func dropLeavingVeil(_ tint: CALayer) {
        guard let index = leavingVeils.firstIndex(where: { $0 === tint }) else { return }
        leavingVeils.remove(at: index)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        tint.removeFromSuperlayer()
        CATransaction.commit()
        updateTintMask()
    }

    /// Start a fade for every overlay that opened or closed between
    /// `previous` and `next`; an opening one that moved takes its new box.
    private func fadeOverlays(from previous: [WebHole], to next: [WebHole]) {
        let timing = overlayFade
        guard timing.duration > 0 else {
            for fade in overlayFades { fade.layer.removeFromSuperlayer() }
            overlayFades = []
            return
        }
        let now = CACurrentMediaTime()
        let before = Set(previous.map(\.id))
        let after = Set(next.map(\.id))
        for hole in previous where hole.id != 0 && !after.contains(hole.id) {
            beginFade(.closing, of: hole, at: now, timing: timing)
        }
        for hole in next where hole.id != 0 {
            if !before.contains(hole.id) {
                beginFade(.opening, of: hole, at: now, timing: timing)
            } else if let fade = overlayFades.first(where: { $0.id == hole.id && $0.direction == .opening }) {
                fade.hole = hole
            }
        }
    }

    private func beginFade(
        _ direction: OverlayFade.Direction, of hole: WebHole, at now: CFTimeInterval, timing: MotionTiming
    ) {
        // Reopened while closing, or closed while opening: turn around from
        // where it is.
        var from: Float = direction == .opening ? 1 : 0
        if let running = overlayFades.first(where: { $0.id == hole.id }) {
            from = running.value(at: now)
            running.layer.removeFromSuperlayer()
            overlayFades.removeAll { $0 === running }
        }
        let fade = OverlayFade(id: hole.id, direction: direction, hole: hole, start: now, timing: timing, from: from)
        fade.layer.opacity = fade.to
        let animation = CABasicAnimation(keyPath: "opacity")
        animation.fromValue = from
        animation.toValue = fade.to
        animation.duration = timing.duration
        animation.timingFunction = MotionLayers.timingFunction(timing.curve)
        fade.layer.add(animation, forKey: "overlay-fade")
        overlayFades.append(fade)
        DispatchQueue.main.asyncAfter(deadline: .now() + timing.duration + 0.02) { [weak self] in
            self?.settleOverlayFades()
        }
    }

    /// Drop the fades that are over by `now`; the mask shows their end state.
    func settleOverlayFades(at now: CFTimeInterval = CACurrentMediaTime()) {
        let done = overlayFades.filter { $0.end <= now }
        guard !done.isEmpty else { return }
        for fade in done { fade.layer.removeFromSuperlayer() }
        overlayFades.removeAll { $0.end <= now }
        applyMask()
    }

    override func layout() {
        super.layout()
        tintHost.frame = bounds
        applyMask()
        updateTintMask()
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
            updateTintMask()
        }
    }

    /// The mask: everything outside the cut-outs, and closing ones still
    /// fading, at full strength; each fading cut-out at the terminals'
    /// opacity there. No mask once nothing is cut out.
    private func applyMask() {
        let closing = overlayFades.filter { $0.direction == .closing }.map { flipped($0.hole) }
        let cut = holes + closing
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        guard !cut.isEmpty else {
            layer?.mask = nil
            return
        }
        mask.frame = bounds
        baseMask.frame = bounds
        baseMask.path = Self.outside(cut, in: bounds)
        for fade in overlayFades {
            let own = flipped(fade.hole)
            // What another overlay covers stays cut out.
            var region = own.path
            for other in holes where other.id != fade.id && other.rect.intersects(own.rect) {
                region = region.subtracting(other.path)
            }
            fade.layer.frame = bounds
            fade.layer.path = region
            if fade.layer.superlayer !== mask { mask.addSublayer(fade.layer) }
        }
        if layer?.mask !== mask { layer?.mask = mask }
    }

    /// `bounds` minus the *union* of `holes`. Built as non-overlapping
    /// pieces, because any fill rule applied to overlapping holes turns the
    /// overlap back into a visible patch: the rectangles outside every hole's
    /// box, then the corners each rounded hole gives back — unless another
    /// hole's box reaches into that corner (its overlay paints there), which
    /// keeps the pieces apart.
    static func outside(_ holes: [WebHole], in bounds: NSRect) -> CGPath {
        var xs: Set<CGFloat> = [bounds.minX, bounds.maxX]
        var ys: Set<CGFloat> = [bounds.minY, bounds.maxY]
        for hole in holes {
            let clipped = hole.rect.intersection(bounds)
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
                if !holes.contains(where: { $0.rect.contains(center) }) {
                    path.addRect(cell)
                }
            }
        }
        for (index, hole) in holes.enumerated() {
            for corner in hole.corners {
                let covered = holes.indices.contains { other in
                    other != index && holes[other].rect.intersects(corner.square)
                }
                if covered { continue }
                path.move(to: corner.tip)
                path.addArc(
                    center: corner.center, radius: corner.radius,
                    startAngle: corner.startAngle, endAngle: corner.endAngle, clockwise: false
                )
                path.closeSubpath()
            }
        }
        return path
    }

    /// The region drawn at full strength (tests).
    var cutoutMaskPath: CGPath? {
        layer?.mask === mask ? baseMask.path : nil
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
