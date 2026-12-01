import AppKit

/// How a pane is drawn besides its model.
struct PaneChrome: Equatable {
    var focused: Bool
    /// Some drawn pane is focused, so unfocused headers dim.
    var anyFocused: Bool
    var maximized: Bool
    /// A pane drag is in flight (`.dnd-active`): the focused header's
    /// inversion and the review-link tints give way to the neutral look.
    var dragActive = false
}

/// The rectangle a pane is moving through, so an interrupting snapshot can
/// start its motion from what is on screen.
struct PaneFlight {
    var id: Int
    var from: CGRect
    var to: CGRect
    var start: CFTimeInterval
    var duration: CFTimeInterval
    var curve: CubicBezier

    func frame(at time: CFTimeInterval) -> CGRect {
        guard duration > 0 else { return to }
        let progress = min(max((time - start) / duration, 0), 1)
        return GridGeometry.interpolate(from, to, curve.value(at: progress))
    }
}

/// One pane of the grid (`.leaf-frame`): drop shadow, rounded clip holding
/// the header and the body, 1 px border, and the focus / unread rings; and
/// the wave 2 states: the unread glow, the lifted look of a dragged pane, and
/// the file-drop and review-link highlights; and wave 3's drag looks: the
/// mock card that stands in for a dragged pane's body, the snapped look of
/// a dragged pane in its landing slot, and the shrink of every other pane
/// while a drag is on (`.dnd-active`).
///
/// The body is transparent and click-through when the active tab's body is
/// web; it is filled and hosts the tab's Ghostty terminal when it is native.
@MainActor
final class GridPaneView: GridBaseView {
    let paneId: String
    private(set) var model: GridPane
    private(set) var chrome = PaneChrome(focused: false, anyFocused: false, maximized: false)
    private var palette: GridPalette?

    private let shadowView = ShadowView(frame: .zero)
    private let clipView = GridBaseView(frame: .zero)
    let headerView = HeaderView(frame: .zero)
    let bodyView = GridBaseView(frame: .zero)
    private let emptyLabel = LabelView(frame: .zero)
    private let borderView = PassiveView(frame: .zero)
    private let focusRing = PassiveView(frame: .zero)
    private let unreadInner = PassiveView(frame: .zero)
    private let unreadOuter = PassiveView(frame: .zero)
    /// `0 0 18px -4px` success glow of an unread pane, pulsing.
    private let unreadGlow = OuterShadowView(frame: .zero)
    /// The deep shadow and accent rings of a dragged pane (`.pane-dragging`).
    private let liftShadow = OuterShadowView(frame: .zero)
    private let liftRingOuter = PassiveView(frame: .zero)
    private let liftRingInner = PassiveView(frame: .zero)
    /// A dragged pane snapped into its landing slot (`.is-edge-snapped`):
    /// `0 0 0 1px foreground/28%, 0 14px 32px -18px rgba(0,0,0,.6)`.
    private let snapShadow = OuterShadowView(frame: .zero)
    private let snapRing = PassiveView(frame: .zero)
    /// Every other pane while a drag is on (`.dnd-active .leaf-frame`):
    /// `0 0 0 1px rgba(113,113,122,.5), 0 10px 24px -12px rgba(0,0,0,.7)`.
    private let shrinkShadow = OuterShadowView(frame: .zero)
    private let shrinkRing = PassiveView(frame: .zero)
    /// `.file-drop-target`: inner 3 px outline, accent ring, shadow and glow,
    /// and the dimmed body.
    private let dropShadow = OuterShadowView(frame: .zero)
    private let dropRingOuter = PassiveView(frame: .zero)
    private let dropRingInner = PassiveView(frame: .zero)
    private let bodyDim = PassiveView(frame: .zero)
    /// `.pane-review-linked .terminal-chrome-body`: 3 % foreground.
    private let bodyTint = PassiveView(frame: .zero)
    /// The mock card of a dragged pane (`.pane-drag-body`): the harness icon
    /// on the terminal background, over the whole body.
    private let dragBody = PassiveView(frame: .zero)
    private let dragBodyIcon = KindIconView(frame: .zero)

    /// Whether the pane is drawn in the latest snapshot.
    var shown = false
    /// Not drawn any more, but still on screen while it fades out.
    var fadingOut = false
    /// Where the pane is going, in grid coordinates (bottom-left origin).
    var targetFrame: CGRect = .zero
    /// The current motion, if any.
    var flight: PaneFlight?
    /// The active tab's body is a live native terminal.
    var hasNativeBody = false {
        didSet {
            if hasNativeBody != oldValue {
                applyBodyFill()
                updateDragBody()
            }
        }
    }
    /// Picked up by a pane drag: scaled a hair, deeper shadow, accent rings.
    private(set) var lifted = false
    /// Sitting in its landing slot while the drag goes on: a quiet ring and
    /// a soft shadow instead of the lift.
    private(set) var snapped = false
    /// Another pane is being dragged: scaled to `dndShrink` with a quiet ring.
    private(set) var shrunk = false
    /// The body is the mock card: the pane is being dragged (or its drop is
    /// not settled yet). Its terminal is covered and keeps its size.
    private(set) var mock = false
    /// The size the drag scale was last centered on.
    private var scaleSize: CGSize = .zero

    /// `--dnd-pane-shrink`: every pane but the dragged one during a drag, and
    /// the dragged one once it sits in its landing slot.
    static let dndShrink: CGFloat = 0.965
    /// `.pane-dragging`: the lifted pane under the pointer.
    static let liftScale: CGFloat = 1.02

    /// The scale the drag looks give the pane (1 when none applies).
    var dragScale: CGFloat {
        if lifted { return GridPaneView.liftScale }
        return snapped || shrunk ? GridPaneView.dndShrink : 1
    }

    init(model: GridPane) {
        paneId = model.id
        self.model = model
        super.init(frame: .zero)
        clipView.layer?.masksToBounds = true
        if #available(macOS 14.0, *) { clipView.clipsToBounds = true }
        bodyView.layer?.masksToBounds = true
        if #available(macOS 14.0, *) { bodyView.clipsToBounds = true }
        emptyLabel.alignment = .center
        emptyLabel.isHidden = true
        for ring in [focusRing, unreadInner, unreadOuter, liftRingOuter, liftRingInner,
                     dropRingOuter, dropRingInner, bodyDim, bodyTint, dragBody, snapRing, shrinkRing]
        {
            ring.isHidden = true
        }
        for effect in [unreadGlow, liftShadow, dropShadow, snapShadow, shrinkShadow] {
            effect.isHidden = true
            effect.alphaValue = 0
        }
        liftRingOuter.alphaValue = 0
        liftRingInner.alphaValue = 0
        snapRing.alphaValue = 0
        shrinkRing.alphaValue = 0
        dragBodyIcon.alphaValue = 0.42
        dragBody.addSubview(dragBodyIcon)
        addSubview(shrinkShadow)
        addSubview(liftShadow)
        addSubview(snapShadow)
        addSubview(dropShadow)
        addSubview(unreadGlow)
        addSubview(shadowView)
        addSubview(clipView)
        clipView.addSubview(bodyView)
        clipView.addSubview(bodyTint)
        clipView.addSubview(bodyDim)
        clipView.addSubview(dragBody)
        clipView.addSubview(headerView)
        bodyView.addSubview(emptyLabel)
        addSubview(borderView)
        addSubview(focusRing)
        addSubview(unreadOuter)
        addSubview(unreadInner)
        addSubview(dropRingInner)
        addSubview(dropRingOuter)
        addSubview(liftRingOuter)
        addSubview(liftRingInner)
        addSubview(snapRing)
        addSubview(shrinkRing)
    }

    // MARK: Model

    func configure(model: GridPane, chrome: PaneChrome, palette: GridPalette, font: NSFont, emptyFont: NSFont) {
        self.model = model
        let chromeChanged = chrome != self.chrome
        self.chrome = chrome
        self.palette = palette

        let reviewLinked = model.highlight == .reviewLink && !chrome.dragActive
        let headerFocused = chrome.focused && !chrome.dragActive
        headerView.configure(
            pane: model,
            state: HeaderState(
                focused: headerFocused, maximized: chrome.maximized,
                reviewTint: reviewLinked && !headerFocused
            ),
            palette: palette,
            font: font
        )
        // Unfocused headers dim while some pane is focused (180 ms ease-out).
        let headerAlpha: CGFloat = chrome.anyFocused && !chrome.focused ? palette.headerDimOpacity : 1
        if headerView.alphaValue != headerAlpha {
            if placed, chromeChanged {
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.18
                    context.timingFunction = CAMediaTimingFunction(name: .easeOut)
                    headerView.animator().alphaValue = headerAlpha
                }
            } else {
                headerView.alphaValue = headerAlpha
            }
        }

        let radius = chrome.maximized ? 0 : palette.radius
        shadowView.isHidden = chrome.maximized
        shadowView.layer?.cornerRadius = radius
        borderView.isHidden = chrome.maximized
        borderView.layer?.borderWidth = 1
        borderView.layer?.borderColor = palette.border.cgColor
        borderView.layer?.cornerRadius = radius
        clipView.layer?.cornerRadius = max(0, radius - 1)

        // The green unread ring wins over the focus ring; neither shows maximized.
        let activeTab = model.activeTab
        let unread = activeTab.map {
            $0.unread && ($0.agentState == .completed || $0.agentState == .errored)
        } ?? false
        let showsUnread = unread && !chrome.maximized
        let showsFocus = chrome.focused && !showsUnread && !chrome.maximized
        focusRing.isHidden = !showsFocus
        focusRing.layer?.borderWidth = 1
        focusRing.layer?.borderColor = palette.borderFocused.cgColor
        focusRing.layer?.cornerRadius = max(0, radius - 1)
        unreadInner.isHidden = !showsUnread
        unreadInner.layer?.borderWidth = 2
        unreadInner.layer?.borderColor = palette.stateCompleted.cgColor
        unreadInner.layer?.cornerRadius = max(0, radius - 1)
        unreadOuter.isHidden = !showsUnread
        unreadOuter.layer?.borderWidth = 1
        unreadOuter.layer?.borderColor = palette.stateCompleted.withAlpha(0.55).cgColor
        unreadOuter.layer?.cornerRadius = radius + 1
        setRingPulse(unreadInner, on: showsUnread)
        setRingPulse(unreadOuter, on: showsUnread)
        // `0 0 18px -4px success/60%`, pulsing 14 px / 50 % ↔ 22 px / 75 %.
        unreadGlow.setShadows([OuterShadow(color: palette.stateCompleted.withAlpha(0.5), blur: 14, spread: -4)])
        unreadGlow.setVisible(showsUnread, animated: false)
        unreadGlow.setPulse(showsUnread
            ? [OuterShadow(color: palette.stateCompleted.withAlpha(0.75), blur: 22, spread: -4)]
            : nil)

        // File drop: above the rest, outlined, glowing, its body dimmed.
        let fileDrop = model.highlight == .fileDrop && !chrome.maximized
        dropRingInner.isHidden = !fileDrop
        dropRingInner.layer?.borderWidth = 3
        dropRingInner.layer?.borderColor = palette.headerText.withAlpha(0.92).cgColor
        dropRingInner.layer?.cornerRadius = radius
        dropRingOuter.isHidden = !fileDrop
        dropRingOuter.layer?.borderWidth = 1
        dropRingOuter.layer?.borderColor = palette.projectAccent.withAlpha(0.55).cgColor
        dropRingOuter.layer?.cornerRadius = radius + 1
        dropShadow.setShadows([
            OuterShadow(color: RGBA(0, 0, 0, 0.78), y: 24, blur: 58, spread: -18),
            OuterShadow(color: palette.projectAccent.withAlpha(0.70), blur: 34, spread: -12),
        ])
        dropShadow.setVisible(fileDrop, animated: false)
        // `blur(4px) brightness(.46)`: the brightness part, over any body.
        bodyDim.isHidden = !fileDrop
        bodyDim.layer?.backgroundColor = RGBA(0, 0, 0, 0.54).cgColor

        // Review link: a quiet 3 % tint over the body.
        bodyTint.isHidden = !reviewLinked
        bodyTint.layer?.backgroundColor = palette.headerText.withAlpha(0.03).cgColor

        // Lifted (`.pane-dragging`): `0 0 0 1px accent/.55, 0 0 0 3px
        // accent/.1, 0 30px 60px -15px rgba(0,0,0,.75), 0 12px 30px -6px
        // accent/.22`.
        liftShadow.setShadows([
            OuterShadow(color: RGBA(0, 0, 0, 0.75), y: 30, blur: 60, spread: -15),
            OuterShadow(color: palette.accent.withAlpha(0.22), y: 12, blur: 30, spread: -6),
        ])
        liftRingOuter.layer?.borderWidth = 3
        liftRingOuter.layer?.borderColor = palette.accent.withAlpha(0.10).cgColor
        liftRingOuter.layer?.cornerRadius = radius + 3
        liftRingInner.layer?.borderWidth = 1
        liftRingInner.layer?.borderColor = palette.accent.withAlpha(0.55).cgColor
        liftRingInner.layer?.cornerRadius = radius + 1
        snapShadow.setShadows([OuterShadow(color: RGBA(0, 0, 0, 0.6), y: 14, blur: 32, spread: -18)])
        snapRing.layer?.borderWidth = 1
        snapRing.layer?.borderColor = palette.headerText.withAlpha(0.28).cgColor
        snapRing.layer?.cornerRadius = radius + 1
        // The web hard-codes these two (zinc-500 at half alpha, and black), as
        // it does the other drag shadows; they are not theme tokens.
        shrinkShadow.setShadows([OuterShadow(color: RGBA(0, 0, 0, 0.7), y: 10, blur: 24, spread: -12)])
        shrinkRing.layer?.borderWidth = 1
        shrinkRing.layer?.borderColor = RGBA(113 / 255, 113 / 255, 122 / 255, 0.5).cgColor
        shrinkRing.layer?.cornerRadius = radius + 1
        // `background: var(--terminal-bg)`, which the snapshot sends as `pane`.
        dragBody.layer?.backgroundColor = palette.pane.cgColor
        dragBodyIcon.image = GridGlyphs.kindIcon(model.kind, color: palette.headerText)

        emptyLabel.isHidden = model.kind != "empty"
        emptyLabel.text = "empty"
        emptyLabel.font = emptyFont
        emptyLabel.color = palette.headerTextMuted.withAlpha(0.45 / 0.65)
        applyBodyFill()
    }

    private func applyBodyFill() {
        let fill = hasNativeBody ? (palette?.pane ?? .clear) : .clear
        bodyView.layer?.backgroundColor = fill.cgColor
    }

    /// The pane's active tab when its body is native and spawned.
    var nativeSessionId: String? {
        guard let tab = model.activeTab, tab.nativeBody else { return nil }
        return tab.sessionId
    }

    // MARK: Geometry

    /// Lift the pane off the grid for a drag, or set it back down. The scale
    /// eases (`--motion-ease`); shadow and rings fade like the web's
    /// `box-shadow 220ms ease`. `size` is the size the pane is lifted at,
    /// when its frame is still changing (see `setLiftScale`).
    func setLifted(_ value: Bool, animated: Bool, size: CGSize? = nil) {
        guard value != lifted else { return }
        lifted = value
        applyScale(duration: animated ? 0.16 : 0, size: size)
        liftShadow.setVisible(value, animated: animated)
        fadeRings([liftRingOuter, liftRingInner], visible: value, animated: animated)
    }

    /// Show or drop the snapped look (`.is-edge-snapped`): the drag-time
    /// shrink every other pane wears, so the pane reads at its slot's size
    /// next to them. With `pop`, it pops in from 95 % of that over 200 ms
    /// (`edge-snap-pop`).
    func setSnapped(_ value: Bool, animated: Bool, pop: Bool = false) {
        let changed = value != snapped
        snapped = value
        if pop {
            applyScale(duration: 0.2, from: dragScale * 0.95)
        } else if changed {
            applyScale(duration: animated ? 0.22 : 0)
        }
        guard changed else { return }
        snapShadow.setVisible(value, animated: animated)
        fadeRings([snapRing], visible: value, animated: animated)
    }

    /// Shrink for another pane's drag, or come back (`transform 220ms
    /// var(--motion-ease)`, `box-shadow 220ms ease`).
    func setShrunk(_ value: Bool, animated: Bool) {
        guard value != shrunk else { return }
        shrunk = value
        applyScale(duration: animated ? 0.22 : 0)
        shrinkShadow.setVisible(value, animated: animated)
        fadeRings([shrinkRing], visible: value, animated: animated)
    }

    /// Show the mock card instead of the body, or the body again.
    func setMock(_ value: Bool) {
        guard value != mock else { return }
        mock = value
        updateDragBody()
    }

    /// Scale to `dragScale`, about the center of a pane of `size` (default:
    /// its current size).
    private func applyScale(
        duration: Double,
        from: CGFloat? = nil,
        size: CGSize? = nil,
        timing: CAMediaTimingFunction? = nil
    ) {
        let size = size ?? bounds.size
        scaleSize = size
        setLiftScale(self, dragScale, duration: duration, from: from, size: size, timing: timing)
    }

    private func fadeRings(_ rings: [NSView], visible: Bool, animated: Bool) {
        for ring in rings {
            ring.isHidden = false
            if animated {
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.22
                    ring.animator().alphaValue = visible ? 1 : 0
                }
            } else {
                ring.alphaValue = visible ? 1 : 0
            }
        }
    }

    private func updateDragBody() {
        dragBody.isHidden = !mock
    }

    /// The body's size for a pane frame of `size`.
    func bodySize(for size: CGSize) -> CGSize {
        GridGeometry.bodyRect(frameSize: size, headerHeight: palette?.headerHeight ?? 33).size
    }

    /// Lay out every child for a pane frame of `size`. With `animated`, inside
    /// an animation group, the children move with the frame.
    func layoutContents(size: CGSize, animated: Bool) {
        let headerHeight = palette?.headerHeight ?? 33
        let full = CGRect(origin: .zero, size: size)
        let clip = GridGeometry.clipRect(frameSize: size)
        let header = GridGeometry.relative(
            GridGeometry.headerRect(frameSize: size, headerHeight: headerHeight), to: clip)
        let body = GridGeometry.relative(
            GridGeometry.bodyRect(frameSize: size, headerHeight: headerHeight), to: clip)

        let radius = chrome.maximized ? 0 : CGFloat(palette?.radius ?? 12)
        let effects = full.insetBy(dx: -OuterShadowView.margin, dy: -OuterShadowView.margin)
        for effect in [liftShadow, snapShadow, shrinkShadow, dropShadow, unreadGlow] {
            place(effect, effects, animated: animated)
            effect.layout(frameSize: size, radius: radius, animated: animated)
        }
        place(shadowView, full, animated: animated)
        place(clipView, clip, animated: animated)
        place(headerView, header, animated: animated)
        headerView.layoutContents(size: header.size, animated: animated)
        place(bodyView, body, animated: animated)
        place(bodyTint, body, animated: animated)
        place(bodyDim, body, animated: animated)
        place(dragBody, body, animated: animated)
        let iconSide: CGFloat = 30
        place(dragBodyIcon, CGRect(
            x: (body.width - iconSide) / 2, y: (body.height - iconSide) / 2,
            width: iconSide, height: iconSide
        ), animated: animated)
        place(emptyLabel, CGRect(origin: .zero, size: body.size), animated: animated)
        place(borderView, full, animated: animated)
        place(focusRing, full.insetBy(dx: 1, dy: 1), animated: animated)
        place(unreadInner, full.insetBy(dx: 1, dy: 1), animated: animated)
        place(unreadOuter, full.insetBy(dx: -1, dy: -1), animated: animated)
        place(dropRingInner, full, animated: animated)
        place(dropRingOuter, full.insetBy(dx: -1, dy: -1), animated: animated)
        place(liftRingInner, full.insetBy(dx: -1, dy: -1), animated: animated)
        place(liftRingOuter, full.insetBy(dx: -3, dy: -3), animated: animated)
        place(snapRing, full.insetBy(dx: -1, dy: -1), animated: animated)
        place(shrinkRing, full.insetBy(dx: -1, dy: -1), animated: animated)
        // A scale is centered on the pane: when its size changes, the center
        // moves with it, on the same curve as the frame.
        if dragScale != 1, size != scaleSize {
            let context = NSAnimationContext.current
            applyScale(
                duration: animated ? context.duration : 0, size: size,
                timing: animated ? context.timingFunction : nil)
        }
    }

    // MARK: Pointer

    /// Header, and the body when it is native, take the pointer; the border,
    /// the gutters and a web body pass it to the webview underneath.
    override func hitTest(_ point: NSPoint) -> NSView? {
        guard shown, !isHidden, alphaValue > 0.5 else { return nil }
        guard let hit = super.hitTest(point) else { return nil }
        if hit.isDescendant(of: headerView) { return hit }
        if hasNativeBody, hit.isDescendant(of: bodyView), !hit.isHidden { return hit }
        return nil
    }
}

/// The pane's drop shadow (`0 1px 2px rgb(0 0 0 / .45)`). Core Animation
/// derives the shadow from this layer's own 1 px black ring, which the pane's
/// opaque border covers; the shadow then follows an animating frame by itself.
@MainActor
final class ShadowView: PassiveView {
    override init(frame: NSRect) {
        super.init(frame: frame)
        guard let layer else { return }
        layer.borderWidth = 1
        layer.borderColor = CGColor(srgbRed: 0, green: 0, blue: 0, alpha: 1)
        layer.shadowColor = CGColor(srgbRed: 0, green: 0, blue: 0, alpha: 1)
        layer.shadowOpacity = 0.45
        layer.shadowRadius = 1
        layer.shadowOffset = CGSize(width: 0, height: -1)
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        // "Down" depends on whether this layer's geometry ends up flipped.
        if let layer {
            layer.shadowOffset = CGSize(width: 0, height: layer.contentsAreFlipped() ? 1 : -1)
        }
    }
}
