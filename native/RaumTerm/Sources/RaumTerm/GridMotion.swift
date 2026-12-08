import CoreGraphics
import Foundation

// Pure motion model of the native grid. No AppKit: everything here is
// unit-tested.
//
// The web's pane motion (`styles.css`, the `--pane-ease` / `--pane-move` /
// `--pane-zoom` tokens `dev` introduced, `.leaf-frame`, `.surface-motion`,
// `pane-enter` and the maximize choreography) is ONE curve that leaves fast
// and spends most of its time settling, with two durations scaled to the
// distance travelled. The grid uses exactly those numbers.
//
// A moving pane is a `MotionTrack`: where it is going (its model rect) plus
// residual offsets that decay to zero, one per retarget. That is the sum Core
// Animation draws from the additive animations the pane's layers carry
// (`GridMotionLayers.swift`), so a new destination never restarts the motion:
// the residual of the old one keeps decaying while the new one starts, and
// position and velocity stay continuous.

/// The web's pane motion tokens, as the snapshot sends them (contract 6's
/// `motion` object), with `styles.css`'s values as defaults.
struct PaneMotion: Equatable {
    /// `--pane-ease: cubic-bezier(0.32, 0.72, 0, 1)`.
    var ease: CubicBezier
    /// `--pane-move: 240ms`: a reflow (split, close, swap) and the drag's
    /// settle and cancel.
    var move: Double
    /// `--pane-zoom: 320ms`: maximize and restore.
    var zoom: Double
    /// The drag reflow (`--pane-drag-reflow`): a drag preview, a touch quicker
    /// than an idle one (200 ms), as it answers a pointer still moving; also
    /// the card's snap into its landing slot and its glide back.
    var drag: MotionTiming
    /// The drag-time shrink of the other panes.
    var shrink: MotionTiming
    /// `--dnd-pane-shrink`: how far the other panes (and a snapped card)
    /// shrink during a drag. 1 — no shrink — when the snapshot's `motion`
    /// has no `dragShrink` (reduced motion: the web does not shrink either).
    var shrinkScale: CGFloat = PaneMotion.defaultShrinkScale
    /// `pane-enter`: its timing, and the scale and opacity it starts from
    /// (`--pane-enter-scale`, `--pane-enter-opacity`).
    var enter: MotionTiming
    var enterScale: CGFloat = PaneMotion.defaultEnterScale
    var enterOpacity: CGFloat = 0
    /// How far a maximized pane's siblings sink (`--pane-sibling-scale`);
    /// 1 under reduced motion, where they just hide.
    var recedeScale: CGFloat = PaneMotion.defaultRecedeScale
    /// Maximize siblings: fade out (`out`), fade back in after a restore
    /// (`in`, after `siblingsInDelay`).
    var siblingsOut: MotionTiming
    var siblingsIn: MotionTiming
    var siblingsInDelay: Double
    /// The chrome's fades (contract 6 `motion.border` / `shadow` / `dim` /
    /// `controls`): the focused edge's colour, the elevation cross-fade,
    /// the unfocused panes' recede (and the header fill), the header
    /// controls' strength. Each is the snapshot's when it sends one, else
    /// `styles.css`'s (below); none runs when `motion` is empty (reduced
    /// motion).
    var border = PaneMotion.borderTiming
    var shadow = PaneMotion.shadowTiming
    var dim = PaneMotion.dimTiming
    var controls = PaneMotion.controlsTiming
    /// A web overlay over the grid (a menu, the doppel chat, a toast)
    /// opening or closing (contract 6 `motion.overlay`, `--overlay-fade`):
    /// the terminals fade out of its cut-out as it fades in, and back in as
    /// it fades out, on its clock (`CutoutView`).
    var overlay = PaneMotion.overlayTiming

    static let defaultEase: [Double] = [0.32, 0.72, 0, 1]
    /// `--dnd-pane-shrink` in `styles.css`.
    static let defaultShrinkScale: CGFloat = 0.965
    static let standard = PaneMotion(ease: CubicBezier(defaultEase), move: 0.24, zoom: 0.32)

    /// `styles.css` defaults of the motions above.
    static let dragReflowDuration = 0.20
    /// `.leaf-frame.pane-entering`: `pane-enter 280ms var(--pane-ease)`, from
    /// opacity 0 and `scale(0.96)`.
    static let enterDuration = 0.28
    static let defaultEnterScale: CGFloat = 0.96
    /// Maximize: the siblings sink to `scale(0.97)` over `--pane-zoom` and
    /// fade out over 140 ms ease-out; restore: they come back up over
    /// `--pane-zoom` and fade in over 220 ms ease-out after 100 ms.
    static let defaultRecedeScale: CGFloat = 0.97
    static let recedeFadeOut = 0.14
    static let recedeFadeIn = 0.22
    static let recedeFadeInDelay = 0.10
    /// `box-shadow 240ms ease` (the elevation states cross-fade).
    static let elevationFade = 0.24
    /// `border-color 180ms ease-out` (focus).
    static let borderFade = 0.18
    /// Header and body `opacity 180ms ease-out` (the unfocused panes recede).
    static let dimFade = 0.18
    /// The header controls' fade (`--pane-controls-fade`, ease-out).
    static let controlsFade = 0.15
    /// A web overlay's open and close (`--overlay-fade`, ease-out): the
    /// floating panels' `animate-in` / `animate-out`.
    static let overlayFade = 0.15
    /// CSS `ease-out`.
    static let easeOut = CubicBezier(0, 0, 0.58, 1)
    /// CSS `ease`.
    static let cssEaseCurve = CubicBezier(0.25, 0.1, 0.25, 1)
    static let borderTiming = MotionTiming(duration: borderFade, curve: easeOut)
    static let shadowTiming = MotionTiming(duration: elevationFade, curve: cssEaseCurve)
    static let dimTiming = MotionTiming(duration: dimFade, curve: easeOut)
    static let controlsTiming = MotionTiming(duration: controlsFade, curve: easeOut)
    static let overlayTiming = MotionTiming(duration: overlayFade, curve: easeOut)

    init(ease: CubicBezier, move: Double, zoom: Double) {
        self.ease = ease
        self.move = max(0, move)
        self.zoom = max(0, zoom)
        // Reduced motion (`--pane-move: 0`) stills the drag motions too.
        let still = move <= 0
        drag = MotionTiming(duration: still ? 0 : PaneMotion.dragReflowDuration, curve: ease)
        shrink = MotionTiming(duration: self.move, curve: ease)
        enter = MotionTiming(duration: still ? 0 : PaneMotion.enterDuration, curve: ease)
        siblingsOut = MotionTiming(duration: still ? 0 : PaneMotion.recedeFadeOut, curve: PaneMotion.easeOut)
        siblingsIn = MotionTiming(duration: still ? 0 : PaneMotion.recedeFadeIn, curve: PaneMotion.easeOut)
        siblingsInDelay = still ? 0 : PaneMotion.recedeFadeInDelay
        if still {
            for keyPath in [\PaneMotion.border, \.shadow, \.dim, \.controls, \.overlay] {
                self[keyPath: keyPath].duration = 0
            }
        }
    }

    /// From the snapshot's `motion` object: what it lists, and nothing for
    /// what it leaves out (that motion does not run).
    init(spec: GridMotionSpec) {
        func timing(_ key: String) -> MotionTiming {
            spec.timings[key]?.timing ?? MotionTiming(duration: 0, curve: CubicBezier(PaneMotion.defaultEase))
        }
        let move = timing("move")
        self.init(ease: move.curve, move: move.duration, zoom: timing("zoom").duration)
        drag = timing("dragReflow")
        shrink = timing("dragShrink")
        shrinkScale = spec.timings["dragShrink"].map { CGFloat($0.scale ?? Double(PaneMotion.defaultShrinkScale)) } ?? 1
        enter = timing("enter")
        enterScale = spec.timings["enter"]?.scale.map { CGFloat($0) } ?? PaneMotion.defaultEnterScale
        enterOpacity = spec.timings["enter"]?.opacity.map { CGFloat($0) } ?? 0
        siblingsOut = spec.siblingsOut?.timing ?? MotionTiming(duration: 0, curve: PaneMotion.easeOut)
        siblingsIn = spec.siblingsIn?.timing ?? MotionTiming(duration: 0, curve: PaneMotion.easeOut)
        siblingsInDelay = (spec.siblingsIn?.delayMs ?? 0) / 1000
        let siblings = spec.siblingsOut != nil || spec.siblingsIn != nil || spec.siblingsScale != nil
        recedeScale = spec.siblingsScale.map { CGFloat($0) } ?? (siblings ? PaneMotion.defaultRecedeScale : 1)
        // The chrome fades: the snapshot's, `styles.css`'s for a key it
        // leaves out, and none at all when `motion` is empty.
        let empty = spec.timings.isEmpty && spec.siblingsOut == nil && spec.siblingsIn == nil
        func fade(_ key: String, _ fallback: MotionTiming) -> MotionTiming {
            if empty { return MotionTiming(duration: 0, curve: fallback.curve) }
            return spec.timings[key]?.timing ?? fallback
        }
        border = fade("border", PaneMotion.borderTiming)
        shadow = fade("shadow", PaneMotion.shadowTiming)
        dim = fade("dim", PaneMotion.dimTiming)
        controls = fade("controls", PaneMotion.controlsTiming)
        overlay = fade("overlay", PaneMotion.overlayTiming)
    }

    var moveTiming: MotionTiming { MotionTiming(duration: move, curve: ease) }
    var zoomTiming: MotionTiming { MotionTiming(duration: zoom, curve: ease) }
    var dragTiming: MotionTiming { drag }
    var enterTiming: MotionTiming { enter }
}

/// One motion: how long, on which curve.
struct MotionTiming: Equatable {
    var duration: Double
    var curve: CubicBezier

    init(duration: Double, curve: CubicBezier) {
        self.duration = max(0, duration)
        self.curve = curve
    }

    init(_ animation: GridAnimation) {
        self.init(duration: animation.durationMs / 1000, curve: CubicBezier(animation.easing))
    }

    /// The same motion for a retarget of something already moving: the same
    /// duration and settle, but leaving with zero velocity of its own
    /// (`y1 = 0`). The motion in flight keeps its momentum and decays, the
    /// new one eases in on top of it, so the pane turns toward its new
    /// destination without a jolt. (A motion from rest keeps the web's
    /// curve exactly.)
    var continuing: MotionTiming {
        MotionTiming(duration: duration, curve: CubicBezier(curve.x1, 0, curve.x2, curve.y2))
    }

    /// How much of a residual is left at `elapsed` seconds: 1 at the start,
    /// 0 once the motion is over.
    func remaining(at elapsed: Double) -> Double {
        guard duration > 0 else { return elapsed < 0 ? 1 : 0 }
        if elapsed <= 0 { return 1 }
        if elapsed >= duration { return 0 }
        return 1 - curve.value(at: elapsed / duration)
    }
}

/// A rectangle's difference, component by component (x, y, width, height).
struct RectDelta: Equatable {
    var x: CGFloat
    var y: CGFloat
    var w: CGFloat
    var h: CGFloat

    static let zero = RectDelta(x: 0, y: 0, w: 0, h: 0)

    init(x: CGFloat, y: CGFloat, w: CGFloat, h: CGFloat) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
    }

    /// `a − b`.
    init(_ a: CGRect, minus b: CGRect) {
        self.init(x: a.minX - b.minX, y: a.minY - b.minY, w: a.width - b.width, h: a.height - b.height)
    }

    var isZero: Bool { x == 0 && y == 0 && w == 0 && h == 0 }

    func scaled(_ factor: Double) -> RectDelta {
        let f = CGFloat(factor)
        return RectDelta(x: x * f, y: y * f, w: w * f, h: h * f)
    }

    func applied(to rect: CGRect) -> CGRect {
        CGRect(x: rect.minX + x, y: rect.minY + y, width: rect.width + w, height: rect.height + h)
    }
}

/// A pane's frame in motion: the model rect it is going to, and the residual
/// offsets of every retarget still decaying (see the file comment).
struct MotionTrack: Equatable {
    struct Residual: Equatable {
        var offset: RectDelta
        var start: Double
        var timing: MotionTiming

        var end: Double { start + timing.duration }
    }

    /// Where the pane is going (its model frame).
    private(set) var target: CGRect
    private(set) var residuals: [Residual] = []

    init(_ rect: CGRect = .zero) {
        target = rect
    }

    /// Where the pane is drawn at `time`.
    func frame(at time: Double) -> CGRect {
        var delta = RectDelta.zero
        for residual in residuals {
            let left = residual.timing.remaining(at: time - residual.start)
            let part = residual.offset.scaled(left)
            delta = RectDelta(x: delta.x + part.x, y: delta.y + part.y, w: delta.w + part.w, h: delta.h + part.h)
        }
        return delta.applied(to: target)
    }

    /// When the last residual has decayed (the target's time when none is
    /// left).
    var end: Double { residuals.map(\.end).max() ?? -.infinity }

    func isMoving(at time: Double) -> Bool { end > time }

    /// Go to `rect`. With `timing`, from wherever the pane is drawn now: the
    /// old target's distance becomes a residual that decays on `timing`
    /// (`continuing` when something is still moving, so velocity stays
    /// continuous too), and residuals already decaying keep going. Without,
    /// at once: every residual is dropped. Returns the residual added, if
    /// any.
    @discardableResult
    mutating func retarget(to rect: CGRect, at time: Double, timing: MotionTiming?) -> Residual? {
        prune(at: time)
        guard let timing, timing.duration > 0 else {
            target = rect
            residuals = []
            return nil
        }
        let offset = RectDelta(target, minus: rect)
        target = rect
        guard !offset.isZero else { return nil }
        let residual = Residual(
            offset: offset, start: time, timing: residuals.isEmpty ? timing : timing.continuing)
        residuals.append(residual)
        return residual
    }

    /// Move the target without a motion of its own (the pointer drags the
    /// pane): what is still decaying keeps decaying around the new target.
    mutating func shift(to rect: CGRect) {
        target = rect
    }

    /// Stop every motion where the target is.
    mutating func stop() {
        residuals = []
    }

    /// Forget residuals that have decayed.
    mutating func prune(at time: Double) {
        residuals.removeAll { $0.end <= time }
    }
}

/// A pane's scale in motion (the drag lift and shrink, the maximize recede,
/// the entrance), the same way: a target and decaying residuals.
struct ScaleTrack: Equatable {
    struct Residual: Equatable {
        var offset: CGFloat
        var start: Double
        var timing: MotionTiming

        var end: Double { start + timing.duration }
    }

    private(set) var target: CGFloat = 1
    private(set) var residuals: [Residual] = []

    func value(at time: Double) -> CGFloat {
        target + residuals.reduce(0) { sum, residual in
            sum + residual.offset * CGFloat(residual.timing.remaining(at: time - residual.start))
        }
    }

    var end: Double { residuals.map(\.end).max() ?? -.infinity }

    /// Go to `scale`, from what is drawn now (`timing`, `continuing` when
    /// still moving, unless `exact`) or at once (nil).
    mutating func retarget(to scale: CGFloat, at time: Double, timing: MotionTiming?, exact: Bool = false) {
        residuals.removeAll { $0.end <= time }
        guard let timing, timing.duration > 0 else {
            target = scale
            residuals = []
            return
        }
        let offset = target - scale
        target = scale
        guard offset != 0 else { return }
        let curve = residuals.isEmpty || exact ? timing : timing.continuing
        residuals.append(Residual(offset: offset, start: time, timing: curve))
    }

    /// Start from `scale` and settle to the target (an entrance).
    mutating func start(from scale: CGFloat, at time: Double, timing: MotionTiming) {
        guard timing.duration > 0, scale != target else { return }
        residuals.append(Residual(offset: scale - target, start: time, timing: timing))
    }

    /// No scale and nothing moving: the layer needs no transform.
    func isIdentity(at time: Double) -> Bool {
        target == 1 && end <= time
    }
}

/// A scale about the center of a `size` rectangle whose origin is its
/// top-left or bottom-left corner (a view-backed layer's anchor), as the
/// affine parts of a `CATransform3D`: x' = s·x + tx, y' = s·y + ty.
struct CenteredScale: Equatable {
    var scale: CGFloat
    var tx: CGFloat
    var ty: CGFloat

    init(scale: CGFloat, size: CGSize) {
        self.scale = scale
        tx = (1 - scale) * size.width / 2
        ty = (1 - scale) * size.height / 2
    }
}

/// Samples of a pane's transform while its scale or size moves: the scale
/// stays centered on the pane as drawn at every instant, so a scaled pane
/// that also resizes never drifts.
enum TransformSamples {
    /// Sample times from `now` to the end of both tracks (at least one).
    static func times(from now: Double, until end: Double, step: Double = 1.0 / 120, maxCount: Int = 72) -> [Double] {
        guard end > now + 1e-6 else { return [now] }
        let span = end - now
        let count = min(maxCount, max(2, Int((span / step).rounded(.up)) + 1))
        return (0 ..< count).map { now + span * Double($0) / Double(count - 1) }
    }

    static func samples(scale: ScaleTrack, motion: MotionTrack, now: Double) -> [(time: Double, value: CenteredScale)] {
        times(from: now, until: max(scale.end, motion.end)).map { time in
            (time, CenteredScale(scale: scale.value(at: time), size: motion.frame(at: time).size))
        }
    }
}

// MARK: - Appearance

/// How a pane that was not drawn comes onto the grid. As on the web, only
/// a pane the web marks as entering plays an entrance, and the panes a
/// restore uncovers rise back; anything else appears at once (and goes at
/// once: the web neither fades panes in nor out).
enum PaneEntrance: Equatable {
    /// At once.
    case instant
    /// `pane-enter`: a short fade with a hair of scale while the neighbours
    /// glide aside (a split, a spawn, a restore from the dock, an undo).
    case enter
    /// Rises back in after a restore (`.maximize-anim` siblings).
    case recede

    /// - Parameters:
    ///   - canAnimate: the grid can animate at all (it has a window).
    ///   - animated: the snapshot animates.
    ///   - entering: the web marks the pane as entering (contract 6); it
    ///     enters whatever `animated` says.
    ///   - restoring: a maximized pane is being restored, and this is one
    ///     of the panes it covered.
    static func classify(canAnimate: Bool, animated: Bool, entering: Bool, restoring: Bool) -> PaneEntrance {
        guard canAnimate else { return .instant }
        if restoring, animated { return .recede }
        return entering ? .enter : .instant
    }
}

// MARK: - Drag card

/// The mock card of a dragged pane: the harness logo, 30 × 30, centered on
/// the body.
enum DragCardLayout {
    static let iconSide: CGFloat = 30
    /// Room kept around the logo when the body is smaller than it.
    static let minPadding: CGFloat = 4

    /// The logo's box in body coordinates: 30 pt square and centered, or as
    /// large as fits with `minPadding` around it in a smaller body.
    static func iconBox(body: CGSize) -> CGRect {
        let room = min(body.width, body.height) - 2 * minPadding
        let side = max(0, min(iconSide, room))
        return CGRect(x: (body.width - side) / 2, y: (body.height - side) / 2, width: side, height: side)
    }
}

enum GlyphFit {
    /// `size` scaled to fit inside `rect`, centered; empty for a degenerate
    /// size.
    static func aspectFit(_ size: CGSize, in rect: CGRect) -> CGRect {
        guard size.width > 0, size.height > 0, rect.width > 0, rect.height > 0 else {
            return CGRect(x: rect.midX, y: rect.midY, width: 0, height: 0)
        }
        let scale = min(rect.width / size.width, rect.height / size.height)
        let width = size.width * scale
        let height = size.height * scale
        return CGRect(x: rect.midX - width / 2, y: rect.midY - height / 2, width: width, height: height)
    }
}
