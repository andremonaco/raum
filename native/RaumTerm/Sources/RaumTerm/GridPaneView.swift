import AppKit

/// How a pane is drawn besides its model.
struct PaneChrome: Equatable {
    var focused: Bool
    /// Some drawn pane is focused, so the unfocused ones recede.
    var anyFocused: Bool
    var maximized: Bool
    /// A pane drag is in flight: the review-link tints give
    /// way to the neutral look.
    var dragActive = false
    /// A review-linked pane is hovered: every linked header brightens.
    var reviewHover = false
}

/// One pane of the grid (`.leaf-frame`), in `dev`'s design: one flat sheet of
/// `--terminal-bg` (header and body alike) inside a 1 px hairline edge and a
/// soft drop shadow, floating on the app canvas. Focus is elevation (a firmer
/// edge, a deeper shadow); unfocused panes recede to 60 % while some pane is
/// focused. Its edge wears one look at a time (`PaneElevation`: resting,
/// focused, unread, waiting, file drop, the drag looks, the maximize lift),
/// and looks cross-fade.
///
/// The body is transparent and click-through when the active tab's body is
/// web; it is filled and hosts the tab's Ghostty terminal when it is native.
///
/// Every property that moves has one owner: the frame (and everything the
/// pane lays out) `move` / `follow`, through additive animations
/// (`GridMotionLayers.swift`); the transform `updateTransform`
/// (`raum.transform`, sampled from the scale and frame tracks so a scaled
/// pane that resizes stays centered); the opacity `fade` (`raum.fade`).
@MainActor
final class GridPaneView: GridBaseView {
    let paneId: String
    private(set) var model: GridPane
    private(set) var chrome = PaneChrome(focused: false, anyFocused: false, maximized: false)
    private(set) var palette: GridPalette?

    /// Two look slots that cross-fade: shadows below the sheet, rings above.
    private let shadowSlots = [OuterShadowView(frame: .zero), OuterShadowView(frame: .zero)]
    private let ringSlots = [RingSetView(frame: .zero), RingSetView(frame: .zero)]
    private var lookSlot = 0
    /// The look the edge wears.
    private(set) var elevation: PaneElevation?
    private var look: PaneLook?

    private let clipView = GridBaseView(frame: .zero)
    let headerView = HeaderView(frame: .zero)
    let bodyView = GridBaseView(frame: .zero)
    let scrollToBottomButton = GlyphButton(glyph: .scrollToBottom, cornerRadius: 6)
    /// The run buttons of the agent's suggested commands, over the terminal
    /// (contract 10, `GridView+Commands.swift`).
    let commandOverlay = CommandOverlayView(frame: .zero)
    private let borderView = PassiveView(frame: .zero)
    /// Files over the pane: the dimmed body (`brightness(.46)`).
    private let bodyDim = PassiveView(frame: .zero)
    /// A review-linked pane's body tint: 3 % foreground.
    private let bodyTint = PassiveView(frame: .zero)
    /// The mock card of a dragged pane: the harness logo
    /// on the terminal background, over the whole body.
    private let dragBody = PassiveView(frame: .zero)
    private let dragBodyIcon = KindIconView(frame: .zero)
    /// The canvas over the header and a native body of an unfocused pane.
    private let headerVeil = PassiveView(frame: .zero)
    private let bodyVeil = PassiveView(frame: .zero)

    /// Whether the pane is drawn in the latest snapshot.
    var shown = false
    /// Not drawn any more, but still on screen while it fades out.
    var fadingOut = false
    /// Where the pane belongs, in grid coordinates (bottom-left origin): its
    /// slot. A dragged pane is elsewhere meanwhile.
    var targetFrame: CGRect = .zero
    /// The frame in motion (`move`, `follow`).
    private(set) var motion = MotionTrack()
    /// The scale in motion (drag lift and shrink, recede, entrance).
    private(set) var scale = ScaleTrack()
    /// The active tab's body is a live native terminal.
    var hasNativeBody = false {
        didSet {
            if hasNativeBody != oldValue {
                applyBodyFill()
                updateDragBody()
            }
        }
    }

    /// Picked up by a pane drag: scaled a hair, deep shadow, accent rings.
    private(set) var lifted = false
    /// Sitting in its landing slot while the drag goes on: the drag-time
    /// shrink, a quiet ring and a soft shadow instead of the lift.
    private(set) var snapped = false
    /// Another pane is being dragged: scaled to `dndShrink` with a quiet ring.
    private(set) var shrunk = false
    /// Covered by a maximized pane (or rising back from under it): sunk to
    /// the motion's `recedeScale`.
    private(set) var receded = false
    /// Flying to or from the whole grid: `--pane-shadow-lift`.
    private(set) var zooming = false
    /// The body is the mock card: the pane is being dragged (or its drop is
    /// not settled yet). Its terminal is covered and keeps its size.
    private(set) var mock = false
    /// Receded while some other pane is focused.
    private(set) var dimmed = false
    /// Files from Finder are dragged over the native body (contract 7): the
    /// pane looks like the web's file-drop target until they leave.
    private(set) var fileDragHover = false

    /// The web's `file-drop` highlight, or files over the native body.
    private var isFileDropTarget: Bool { fileDragHover }

    /// `--dnd-pane-shrink`: every pane but the dragged one during a drag, and
    /// the dragged one once it sits in its landing slot.
    static let dndShrink: CGFloat = 0.965
    /// The lifted pane under the pointer.
    static let liftScale: CGFloat = 1.02

    /// The scale the drag looks give the pane (1 when none applies).
    var dragScale: CGFloat {
        if lifted { return GridPaneView.liftScale }
        return snapped || shrunk ? (palette?.motion.shrinkScale ?? GridPaneView.dndShrink) : 1
    }

    /// The scale the pane settles to.
    var restingScale: CGFloat {
        dragScale * (receded ? (palette?.motion.recedeScale ?? PaneMotion.defaultRecedeScale) : 1)
    }

    init(model: GridPane) {
        paneId = model.id
        self.model = model
        super.init(frame: .zero)
        setAccessibilityElement(true)
        setAccessibilityRole(.group)
        clipView.layer?.masksToBounds = true
        clipView.clipsToBounds = true
        bodyView.layer?.masksToBounds = true
        bodyView.clipsToBounds = true
        for view in [bodyDim, bodyTint, dragBody, headerVeil, bodyVeil] {
            view.isHidden = true
        }
        for slot in 0 ..< 2 {
            shadowSlots[slot].isHidden = true
            shadowSlots[slot].alphaValue = 0
            ringSlots[slot].isHidden = true
            ringSlots[slot].alphaValue = 0
        }
        headerVeil.alphaValue = 0
        bodyVeil.alphaValue = 0
        dragBodyIcon.alphaValue = 0.42
        dragBody.addSubview(dragBodyIcon)
        for slot in shadowSlots { addSubview(slot) }
        addSubview(clipView)
        clipView.addSubview(bodyView)
        clipView.addSubview(bodyTint)
        clipView.addSubview(commandOverlay)
        scrollToBottomButton.name = "Scroll to bottom"
        scrollToBottomButton.glyphSize = 14
        scrollToBottomButton.layer?.borderWidth = 1
        scrollToBottomButton.isHidden = true
        clipView.addSubview(scrollToBottomButton)
        clipView.addSubview(bodyDim)
        clipView.addSubview(dragBody)
        clipView.addSubview(headerView)
        clipView.addSubview(headerVeil)
        clipView.addSubview(bodyVeil)
        addSubview(borderView)
        for slot in ringSlots { addSubview(slot) }
    }

    // MARK: Model

    func configure(model: GridPane, chrome: PaneChrome, palette: GridPalette, font: NSFont) {
        self.model = model
        // VoiceOver names the pane by its active tab, else its harness.
        let title = model.activeTab?.label ?? ""
        setAccessibilityLabel(title.isEmpty ? TabView.untitled(model.kind) : title)
        let chromeChanged = chrome != self.chrome
        let first = self.palette == nil
        self.chrome = chrome
        self.palette = palette
        let animate = placed && !first

        let reviewLinked = model.highlight == .reviewLink && !chrome.dragActive
        headerView.configure(
            pane: model,
            state: HeaderState(
                focused: chrome.focused, maximized: chrome.maximized,
                reviewTint: reviewLinked, reviewHover: reviewLinked && chrome.reviewHover
            ),
            palette: palette,
            font: font
        )

        // The sheet: one radius for frame and maximized pane alike. The
        // terminal body rounds its bottom corners like `.terminal-surface-body`.
        let radius = CGFloat(palette.radius)
        borderView.layer?.borderWidth = 1
        borderView.layer?.cornerRadius = radius
        clipView.layer?.cornerRadius = max(0, radius - 1)
        // Concentric with the edge's inner curve, so no canvas shows at the
        // body's bottom corners.
        let bodyRadius = max(0, radius - CGFloat(palette.bodyInset))
        for view in [bodyView, bodyVeil, bodyDim] {
            view.layer?.cornerRadius = bodyRadius
            view.layer?.maskedCorners = bottomCorners(of: view)
        }
        // Focus firms up the edge (`border-color 180ms ease-out`).
        let edge = (chrome.focused ? palette.borderFocused : palette.border).cgColor
        if borderView.layer?.borderColor != edge {
            let fadeEdge = palette.motion.border
            animateLayer(borderView.layer, "borderColor", to: edge,
                         duration: animate && chromeChanged ? fadeEdge.duration : 0,
                         timing: MotionLayers.timingFunction(fadeEdge.curve))
        }

        // Unfocused panes recede while some pane is focused: the canvas over
        // header and native body (`opacity 180ms ease-out`).
        for veil in [headerVeil, bodyVeil] {
            veil.layer?.backgroundColor = palette.canvas.withAlpha(1).cgColor
        }
        setDimmed(chrome.anyFocused && !chrome.focused, animated: animate && chromeChanged)

        // File drop dims the body; a review link tints it 3 %.
        bodyDim.isHidden = !isFileDropTarget
        bodyDim.layer?.backgroundColor = RGBA(0, 0, 0, 0.54).cgColor
        bodyTint.isHidden = !reviewLinked
        bodyTint.layer?.backgroundColor = palette.headerText.withAlpha(0.03).cgColor

        scrollToBottomButton.colors = ButtonColors(
            glyph: palette.headerTextMuted,
            hoverGlyph: palette.headerText,
            hoverBackground: palette.tabActive.over(palette.pane),
            background: palette.tabIdle.over(palette.pane)
        )
        scrollToBottomButton.layer?.borderColor = palette.headerText.withAlpha(0.14).cgColor
        scrollToBottomButton.transitionDuration = palette.motion.controls.duration

        // `background: var(--terminal-bg)`, the snapshot's `pane`; the logo
        // keeps its brand colours (42 %).
        dragBody.layer?.backgroundColor = palette.pane.cgColor
        dragBodyIcon.image = GridGlyphs.kindIcon(model.kind, color: palette.headerText)
        dragBodyIcon.viewBox = GridGlyphs.viewBox(model.kind)
        applyBodyFill()
        updateElevation(animated: animate)
    }

    private func applyBodyFill() {
        let fill = hasNativeBody ? (palette?.pane ?? .clear) : .clear
        bodyView.layer?.backgroundColor = fill.cgColor
        // A web body recedes on its own (the web dims it); a mock card does
        // not recede at all.
        bodyVeil.isHidden = !dimmed || !hasNativeBody || mock
    }

    /// The pane's active tab when its body is native and spawned.
    var nativeSessionId: String? {
        guard let tab = model.activeTab, tab.nativeBody else { return nil }
        return tab.sessionId
    }

    /// Whether the active tab's turn ended unacknowledged.
    private var unread: Bool {
        guard let tab = model.activeTab else { return false }
        return tab.unread && (tab.agentState == .completed || tab.agentState == .errored)
    }

    /// Whether a harness in any of the pane's tabs is blocked on the user
    /// (its tab's tint says which). Not in the cross-project spotlight: its
    /// awaiting view shows nothing but such panes, so a ring there would
    /// single none of them out.
    private var waiting: Bool {
        !model.spotlight && model.tabs.contains { $0.agentState == .waiting }
    }

    /// Show (or stop showing) the file-drop look for files dragged over the
    /// native body.
    func setFileDragHover(_ over: Bool) {
        guard over != fileDragHover else { return }
        fileDragHover = over
        bodyDim.isHidden = !isFileDropTarget
        updateElevation(animated: placed)
    }

    // MARK: Edge

    /// Wear the look the pane's state calls for; a new state cross-fades
    /// (`box-shadow 240ms ease`). The look not shown is hidden, so nothing
    /// of it (an accent ring, a glow) can linger at the pane's edge.
    private func updateElevation(animated: Bool) {
        guard let palette else { return }
        let next = PaneElevation.resolve(
            focused: chrome.focused, unread: unread, waiting: waiting, fileDrop: isFileDropTarget,
            shrunk: shrunk, lifted: lifted, snapped: snapped, zooming: zooming
        )
        let nextLook = PaneLook.of(next, palette: palette)
        guard next != elevation || nextLook != look else { return }
        let shadowFade = palette.motion.shadow
        let crossFade = animated && elevation != nil && next != elevation && shadowFade.duration > 0
        elevation = next
        look = nextLook
        let radius = CGFloat(palette.radius)
        guard crossFade else {
            configureSlot(lookSlot, nextLook, radius: radius)
            for view in [shadowSlots[lookSlot], ringSlots[lookSlot]] as [NSView] {
                view.isHidden = false
                fade(view, to: 1, duration: 0)
            }
            retireSlot(1 - lookSlot, duration: 0)
            return
        }
        let old = lookSlot
        lookSlot = 1 - old
        configureSlot(lookSlot, nextLook, radius: radius)
        let curve = MotionLayers.timingFunction(shadowFade.curve)
        for view in [shadowSlots[lookSlot], ringSlots[lookSlot]] as [NSView] {
            view.isHidden = false
            fade(view, to: 1, duration: shadowFade.duration, timing: curve)
        }
        retireSlot(old, duration: shadowFade.duration, timing: curve)
    }

    private func configureSlot(_ slot: Int, _ look: PaneLook, radius: CGFloat) {
        let shadow = shadowSlots[slot]
        shadow.setPulse(nil)
        shadow.setShadows(look.shadows)
        shadow.layout(frameSize: bounds.size, radius: radius)
        shadow.setPulse(look.pulse)
        ringSlots[slot].configure(rings: look.rings, paneRadius: radius)
        ringSlots[slot].layout(paneSize: bounds.size)
    }

    /// Fade a slot out and hide it, its pulses stopped.
    private func retireSlot(_ slot: Int, duration: Double, timing: CAMediaTimingFunction = cssEase) {
        let shadow = shadowSlots[slot]
        let rings = ringSlots[slot]
        for view in [shadow, rings] as [NSView] {
            fade(view, to: 0, duration: duration, timing: timing) { [weak self] in
                guard let self, self.lookSlot != slot else { return }
                view.isHidden = true
                shadow.setPulse(nil)
                rings.stopPulses()
            }
        }
    }

    /// The shown look's ring frames and radii in pane coordinates
    /// (inspection for tests).
    var shownRings: (frames: [CGRect], radii: [CGFloat], rings: [PaneRing]) {
        let slot = ringSlots[lookSlot]
        return (slot.ringFrames, slot.ringRadii, slot.rings)
    }

    /// Whether the shown look's shadows and rings move with the pane's
    /// frame motion (inspection for tests).
    var shownLookRidesMotion: Bool {
        shadowSlots[lookSlot].isReshaping && ringSlots[lookSlot].ringsMove
    }

    /// Views of the look not shown that are still visible (inspection for
    /// tests: none once a cross-fade is over).
    var visibleRetiredLook: Bool {
        let other = 1 - lookSlot
        return !shadowSlots[other].isHidden || !ringSlots[other].isHidden
    }

    // MARK: States

    /// Recede (an unfocused pane while some pane is focused) or come back.
    private func setDimmed(_ value: Bool, animated: Bool) {
        let header: CGFloat = value ? CGFloat(1 - (palette?.headerDimOpacity ?? 0.6)) : 0
        let body: CGFloat = value ? CGFloat(1 - (palette?.bodyDimOpacity ?? 0.6)) : 0
        guard value != dimmed || headerVeil.alphaValue != header || bodyVeil.alphaValue != body else { return }
        dimmed = value
        headerVeil.isHidden = false
        if value { applyBodyFill() }
        let dim = palette?.motion.dim ?? PaneMotion.dimTiming
        for (veil, alpha) in [(headerVeil, header), (bodyVeil, body)] {
            fade(veil, to: alpha, duration: animated ? dim.duration : 0,
                 timing: MotionLayers.timingFunction(dim.curve)) { [weak self] in
                guard let self, !self.dimmed else { return }
                veil.isHidden = true
            }
        }
    }

    /// How far the header recedes: the canvas veil's opacity (inspection for
    /// tests; the web's 60 % opacity is a 40 % veil).
    var dimVeilAlpha: CGFloat { headerVeil.isHidden ? 0 : headerVeil.alphaValue }

    /// Lift the pane off the grid for a drag, or set it back down, scaling
    /// on `timing` (nil: at once).
    func setLifted(_ value: Bool, timing: MotionTiming?) {
        guard value != lifted else { return }
        lifted = value
        settleScale(timing: timing)
        updateElevation(animated: timing != nil)
    }

    /// Sit in the landing slot or leave it. The scale
    /// moves on `timing` — the same motion that carries the pane into or
    /// out of the slot, so it arrives at its landing size in one motion.
    func setSnapped(_ value: Bool, timing: MotionTiming?) {
        guard value != snapped else { return }
        snapped = value
        settleScale(timing: timing)
        updateElevation(animated: timing != nil)
    }

    /// Put on the drag look (lifted, snapped) without moving the scale yet.
    /// A look that goes on before a frame move has its shadows and rings
    /// ride that move instead of jumping to its end size; `settleDragScale`
    /// after the move then puts the scale on the move's own clock and curve.
    func setDragLook(lifted: Bool, snapped: Bool, animated: Bool) {
        guard lifted != self.lifted || snapped != self.snapped else { return }
        self.lifted = lifted
        self.snapped = snapped
        updateElevation(animated: animated)
    }

    /// The scale to the drag look's, riding the frame motion just started.
    func settleDragScale(timing: MotionTiming?) {
        settleScale(timing: timing)
    }

    /// Shrink for another pane's drag, or come back
    /// (`transform var(--pane-move) var(--pane-ease)`).
    func setShrunk(_ value: Bool, timing: MotionTiming?) {
        guard value != shrunk else { return }
        shrunk = value
        settleScale(timing: timing)
        updateElevation(animated: timing != nil)
    }

    /// Sink under a maximized pane, or rise back.
    func setReceded(_ value: Bool, timing: MotionTiming?) {
        guard value != receded else { return }
        receded = value
        settleScale(timing: timing)
    }

    /// Fly with the maximize lift (`--pane-shadow-lift`), or land.
    func setZooming(_ value: Bool, animated: Bool) {
        guard value != zooming else { return }
        zooming = value
        updateElevation(animated: animated)
    }

    /// Play the entrance (`pane-enter`): from the motion's `enterScale` and
    /// `enterOpacity` (.96, transparent).
    func enter(motion pane: PaneMotion, now: CFTimeInterval = CACurrentMediaTime()) {
        scale.start(from: restingScale * pane.enterScale, at: now, timing: pane.enterTiming)
        updateTransform(now: now)
        fade(self, to: 1, from: pane.enterOpacity, duration: pane.enter.duration,
             timing: MotionLayers.timingFunction(pane.enter.curve))
    }

    /// Scale to `restingScale`. When the frame has just started a motion of
    /// the same length (a snap into the landing slot, a glide back to the
    /// pointer), the scale rides exactly that motion — same start, same
    /// curve — so size and scale arrive together.
    private func settleScale(timing: MotionTiming?, now: CFTimeInterval = CACurrentMediaTime()) {
        var used = timing
        var exact = false
        if let timing, let frameMotion = motion.residuals.last,
           abs(frameMotion.start - now) < 0.05, frameMotion.timing.duration == timing.duration
        {
            used = frameMotion.timing
            exact = true
        }
        scale.retarget(to: restingScale, at: exact ? motion.residuals.last!.start : now,
                       timing: placed ? used : nil, exact: exact)
        updateTransform(now: now)
    }

    /// Show the mock card instead of the body, or the body again.
    func setMock(_ value: Bool) {
        guard value != mock else { return }
        mock = value
        updateDragBody()
        applyBodyFill()
    }

    private func updateDragBody() {
        dragBody.isHidden = !mock
    }

    // MARK: Geometry

    /// Go to `frame` (grid coordinates). With `timing`, from wherever the
    /// pane is drawn now, retargeting any motion in flight instead of
    /// restarting it; without, at once. Everything the pane lays out moves
    /// with it on the same clock.
    func move(to frame: CGRect, timing: MotionTiming?, now: CFTimeInterval = CACurrentMediaTime()) {
        let animate = placed && (timing?.duration ?? 0) > 0
        let before = animate ? MotionLayers.capture(self) : [:]
        // The track decides the curve (a retarget of a moving pane continues
        // its velocity); everything the pane lays out moves on it.
        let residual = motion.retarget(to: frame, at: now, timing: animate ? timing : nil)
        if !animate {
            MotionLayers.stop(self)
            removeBodyStill()
        }
        if self.frame != frame { self.frame = frame }
        layoutContents(size: frame.size, timing: residual?.timing, start: now)
        if let residual { MotionLayers.animate(root: self, from: before, timing: residual.timing, start: now) }
        placed = true
        updateTransform(now: now)
    }

    /// Follow the pointer to `frame`: the model jumps there, and a motion
    /// still settling (a glide back from the landing slot) keeps settling
    /// around it, so the pane catches up with the pointer without a restart.
    func follow(to frame: CGRect) {
        guard placed, frame.size == self.frame.size else {
            move(to: frame, timing: nil)
            return
        }
        motion.shift(to: frame)
        if self.frame.origin != frame.origin { setFrameOrigin(frame.origin) }
    }

    /// Jump to the end of every motion: frame and scale where they are
    /// going, nothing left to animate.
    func finishMotion(now: CFTimeInterval = CACurrentMediaTime()) {
        motion.stop()
        MotionLayers.stop(self)
        removeBodyStill()
        scale.retarget(to: scale.target, at: now, timing: nil)
        updateTransform(now: now)
    }

    /// Whether the pane is still moving at `time`.
    func isMoving(at time: CFTimeInterval = CACurrentMediaTime()) -> Bool {
        motion.isMoving(at: time)
    }

    /// Where the pane is drawn at `time`, in grid coordinates: its frame in
    /// motion, scaled about its center as its transform draws it. While
    /// nothing moves and the scale is 1, its frame.
    func drawnFrame(at time: CFTimeInterval = CACurrentMediaTime()) -> CGRect {
        let frame = motion.frame(at: time)
        let shrink = 1 - scale.value(at: time)
        return frame.insetBy(dx: frame.width * shrink / 2, dy: frame.height * shrink / 2)
    }

    // MARK: Body in motion

    /// The still of the terminal's old picture, fading out over the body
    /// while the pane's size moves (`dissolveBody`).
    private var bodyStill: CALayer?
    static let stillFadeKey = "raum.still"
    /// The still fades over this share of the motion, at most `stillFadeMax`:
    /// the curve leaves fast, so by then the frame is nearly its final size.
    static let stillFadeShare = 0.55
    static let stillFadeMax = 0.18

    /// Dissolve the terminal's old picture into its new one while the pane's
    /// size moves. The terminal is already fitted to the size the pane is
    /// going to (one refit, one repaint); `still`, the picture from before
    /// the refit, lies over it in the same place and fades out. Both stay at
    /// their natural size, pinned to the body's top-left and clipped by it —
    /// text is never scaled — so what the two layouts share holds still and
    /// the rest changes softly, instead of the whole body being replaced in
    /// one frame.
    func dissolveBody(from still: CALayer, now: CFTimeInterval = CACurrentMediaTime()) {
        removeBodyStill()
        guard motion.isMoving(at: now), let host = bodyView.layer else { return }
        still.zPosition = 1
        still.opacity = 0
        host.addSublayer(still)
        bodyStill = still
        let duration = min(GridPaneView.stillFadeMax, (motion.end - now) * GridPaneView.stillFadeShare)
        let fadeOut = CABasicAnimation(keyPath: "opacity")
        fadeOut.fromValue = 1
        fadeOut.toValue = 0
        fadeOut.duration = duration
        fadeOut.beginTime = now
        fadeOut.fillMode = .backwards
        fadeOut.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        still.add(fadeOut, forKey: GridPaneView.stillFadeKey)
        DispatchQueue.main.asyncAfter(deadline: .now() + duration + 0.02) { [weak self, weak still] in
            MainActor.assumeIsolated {
                guard let self, let still, self.bodyStill === still else { return }
                self.removeBodyStill()
            }
        }
    }

    private func removeBodyStill() {
        bodyStill?.removeFromSuperlayer()
        bodyStill = nil
    }

    /// Whether the old picture is still over the body (inspection for tests).
    var showsBodyStill: Bool { bodyStill != nil }

    /// The pane's transform: its scale about its center as drawn at every
    /// instant, sampled from the scale and frame motions.
    private func updateTransform(now: CFTimeInterval) {
        guard let layer else { return }
        if scale.isIdentity(at: now) {
            layer.removeAnimation(forKey: "raum.transform")
            return
        }
        let samples = TransformSamples.samples(scale: scale, motion: motion, now: now)
        var values = samples.map { NSValue(caTransform3D: transform($0.value)) }
        var times = samples.map(\.time)
        if values.count == 1 {
            values.append(values[0])
            times.append(now + 0.001)
        }
        let span = max(times.last! - now, 0.001)
        let animation = CAKeyframeAnimation(keyPath: "transform")
        animation.values = values
        animation.keyTimes = times.map { NSNumber(value: ($0 - now) / span) }
        animation.calculationMode = .linear
        animation.duration = span
        animation.beginTime = now
        animation.fillMode = .both
        animation.isRemovedOnCompletion = false
        layer.add(animation, forKey: "raum.transform")
    }

    private func transform(_ scale: CenteredScale) -> CATransform3D {
        var matrix = CATransform3DMakeScale(scale.scale, scale.scale, 1)
        matrix.m41 = scale.tx
        matrix.m42 = scale.ty
        return matrix
    }

    /// The terminal body's size for a pane frame of `size`.
    func bodySize(for size: CGSize) -> CGSize {
        GridGeometry.bodyRect(
            frameSize: size, headerHeight: palette?.headerHeight ?? 33, inset: palette?.bodyInset ?? 1
        ).size
    }

    /// A layer's bottom corners, whichever way its geometry is flipped.
    private func bottomCorners(of view: NSView) -> CACornerMask {
        (view.layer?.contentsAreFlipped() ?? true)
            ? [.layerMinXMaxYCorner, .layerMaxXMaxYCorner]
            : [.layerMinXMinYCorner, .layerMaxXMinYCorner]
    }

    /// Lay out every child for a pane frame of `size`, at once. A motion
    /// (`move`) animates the change; the shadow paths take `timing`.
    func layoutContents(size: CGSize, timing: MotionTiming? = nil, start: CFTimeInterval = 0) {
        let headerHeight = palette?.headerHeight ?? 33
        let full = CGRect(origin: .zero, size: size)
        let clip = GridGeometry.clipRect(frameSize: size)
        let header = GridGeometry.relative(
            GridGeometry.headerRect(frameSize: size, headerHeight: headerHeight), to: clip)
        // The terminal's body (`.terminal-surface-body`, `bodyInset` from the
        // edge), and the chrome's body under the header (the mock card and
        // the review tint), 1 pt in.
        let body = GridGeometry.relative(
            GridGeometry.bodyRect(frameSize: size, headerHeight: headerHeight, inset: palette?.bodyInset ?? 1),
            to: clip)
        let chromeBody = GridGeometry.relative(
            GridGeometry.bodyRect(frameSize: size, headerHeight: headerHeight), to: clip)
        let radius = CGFloat(palette?.radius ?? 12)

        let effects = full.insetBy(dx: -OuterShadowView.margin, dy: -OuterShadowView.margin)
        for slot in shadowSlots {
            place(slot, effects, animated: false)
            slot.layout(frameSize: size, radius: radius, timing: timing, start: start)
        }
        place(clipView, clip, animated: false)
        place(headerView, header, animated: false)
        headerView.layoutContents(size: header.size, animated: false)
        place(headerVeil, header, animated: false)
        place(bodyView, body, animated: false)
        place(commandOverlay, body, animated: false)
        let buttonSize: CGFloat = 28
        let buttonInset: CGFloat = 10
        let buttonFrame = CGRect(
            x: body.maxX - buttonSize - buttonInset, y: body.maxY - buttonSize - buttonInset,
            width: buttonSize, height: buttonSize
        )
        place(scrollToBottomButton, body.contains(buttonFrame) ? buttonFrame : .zero, animated: false)
        place(bodyVeil, body, animated: false)
        place(bodyTint, chromeBody, animated: false)
        place(bodyDim, body, animated: false)
        place(dragBody, chromeBody, animated: false)
        place(dragBodyIcon, DragCardLayout.iconBox(body: chromeBody.size), animated: false)
        place(borderView, full, animated: false)
        for slot in ringSlots {
            place(slot, full, animated: false)
            slot.layout(paneSize: size)
        }
    }

    /// The harness logo's frame on the mock card, in pane coordinates
    /// (inspection for tests).
    var dragGlyphFrame: CGRect {
        let box = convert(dragBodyIcon.bounds, from: dragBodyIcon)
        return GlyphFit.aspectFit(dragBodyIcon.viewBox, in: box)
    }

    /// The body's frame in pane coordinates (inspection for tests).
    var bodyFrameInPane: CGRect { convert(bodyView.bounds, from: bodyView) }

    // MARK: Pointer

    /// Header, and the body when it is native, take the pointer; the border,
    /// the gutters and a web body pass it to the webview underneath.
    override func hitTest(_ point: NSPoint) -> NSView? {
        guard shown, !isHidden, alphaValue > 0.5 else { return nil }
        guard let hit = super.hitTest(point) else { return nil }
        if hit.isDescendant(of: headerView) { return hit }
        if hit === scrollToBottomButton { return hasNativeBody && !mock ? hit : nil }
        if hit.isDescendant(of: commandOverlay) { return hasNativeBody && !mock ? hit : nil }
        if hasNativeBody, hit.isDescendant(of: bodyView), !hit.isHidden { return hit }
        return nil
    }
}
