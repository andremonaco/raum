import AppKit
import CoreText

// Building blocks of the grid's chrome.
//
// Everything is layer-backed and positioned explicitly (no autoresizing, no
// Auto Layout): the grid computes every frame from the snapshot and sets it
// directly; a pane's motion then animates the change of every layer it laid
// out, additively and on one clock (`GridMotionLayers.swift`), so frame,
// header, tabs and terminal move together. (Tab strips making room for a
// dragged tab still use `animator()` inside a group.)
//
// Fills, borders and radii are layer properties, which follow an animating
// bounds for free. Text and glyphs are drawn once at their final size and are
// never stretched: labels are pinned left and clipped while their width moves.

/// Base of every grid view: flipped (top-left origin like the web), layer-
/// backed, children positioned by hand.
@MainActor
class GridBaseView: NSView {
    /// Set once the view has a real frame, so a newly created child is placed
    /// directly instead of flying in from the origin.
    var placed = false
    /// Stacking order among the grid's direct children (higher is in front).
    var zRank = 0

    override var isFlipped: Bool { true }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        autoresizesSubviews = false
        layerContentsRedrawPolicy = .onSetNeedsDisplay
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override func acceptsFirstMouse(for _: NSEvent?) -> Bool { true }
}

/// A view that draws but never takes the pointer (borders, rings, fills).
@MainActor
class PassiveView: GridBaseView {
    override func hitTest(_: NSPoint) -> NSView? { nil }
}

/// Place `view` at `rect`: through the animator when the enclosing animation
/// group should move it, directly otherwise (and always for a first placement).
@MainActor
func place(_ view: GridBaseView, _ rect: CGRect, animated: Bool) {
    if animated, view.placed {
        if view.frame != rect { view.animator().frame = rect }
    } else {
        view.frame = rect
    }
    view.placed = true
}

/// Set a layer property and, with a duration, animate it there from what is
/// on screen. View-backed layers do not animate implicitly, so this is how
/// colors, radii and opacities transition.
@MainActor
func animateLayer(
    _ layer: CALayer?,
    _ keyPath: String,
    to value: Any?,
    duration: Double,
    timing: CAMediaTimingFunction = CAMediaTimingFunction(name: .easeOut)
) {
    guard let layer else { return }
    let from = layer.presentation()?.value(forKeyPath: keyPath) ?? layer.value(forKeyPath: keyPath)
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    layer.setValue(value, forKeyPath: keyPath)
    CATransaction.commit()
    guard duration > 0 else {
        layer.removeAnimation(forKey: "raum.\(keyPath)")
        return
    }
    let animation = CABasicAnimation(keyPath: keyPath)
    animation.fromValue = from
    animation.toValue = value
    animation.duration = duration
    animation.timingFunction = timing
    layer.add(animation, forKey: "raum.\(keyPath)")
}

/// `--motion-ease`, the app's curve for hover chips.
let motionEase = CAMediaTimingFunction(controlPoints: 0.2, 0.9, 0.25, 1)

// MARK: - Label

/// One line of chrome text, truncated with an ellipsis, vertically centered
/// on its baseline the way CSS centers a `leading-none` line box.
@MainActor
final class LabelView: PassiveView {
    var text = "" { didSet { if text != oldValue { needsDisplay = true } } }
    var font: NSFont = .systemFont(ofSize: 10) { didSet { if font != oldValue { needsDisplay = true } } }
    var color: RGBA = .white { didSet { if color != oldValue { needsDisplay = true } } }
    /// `.kern` 0: no pair kerning, as these labels have always been
    /// measured and drawn.
    private static let kern: CGFloat = 0

    override init(frame: NSRect) {
        super.init(frame: frame)
        layerContentsPlacement = .left
        layer?.masksToBounds = true
    }

    override func setFrameSize(_ newSize: NSSize) {
        if newSize != frame.size { needsDisplay = true }
        super.setFrameSize(newSize)
    }

    /// The width the text takes on one line, untruncated.
    var textWidth: CGFloat {
        guard !text.isEmpty else { return 0 }
        let attributes: [NSAttributedString.Key: Any] = [.font: font, .kern: LabelView.kern]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attributes))
        return CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil)).rounded(.up)
    }

    override func draw(_: NSRect) {
        guard !text.isEmpty, bounds.width > 0,
              let context = NSGraphicsContext.current?.cgContext
        else { return }
        let attributes: [NSAttributedString.Key: Any] = [
            .font: font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): color.cgColor,
            .kern: LabelView.kern,
        ]
        let full = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attributes))
        let fullWidth = CGFloat(CTLineGetTypographicBounds(full, nil, nil, nil))
        var line = full
        if fullWidth > bounds.width {
            let ellipsis = CTLineCreateWithAttributedString(
                NSAttributedString(string: "\u{2026}", attributes: attributes))
            line = CTLineCreateTruncatedLine(full, Double(bounds.width), .end, ellipsis) ?? full
        }
        // Flipped view: y grows downward. CSS centers the line box, so the
        // baseline sits half the (ascender − |descender|) below the middle.
        let scale = window?.backingScaleFactor ?? 2
        let baseline = ((bounds.midY + (font.ascender + font.descender) / 2) * scale).rounded() / scale
        context.saveGState()
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        context.textPosition = CGPoint(x: 0, y: baseline)
        CTLineDraw(line, context)
        context.restoreGState()
    }
}

// MARK: - Usage indicators

/// A session readout in the header's right cluster: the context ring or the
/// usage bars. It is drawn as one of the chrome glyphs (the slot, glyph box,
/// stroke and tone of a window button) and rests and comes up with them.
/// Hovering it shows what it measures (`ChromeTipView`).
@MainActor
final class UsageIndicatorView: GridBaseView {
    enum Style {
        case ring, meter
    }

    /// The slot of a window button.
    static let size = HeaderLayout.buttonSize
    /// Both indicators and the gap between them.
    static let pairWidth = size * 2 + HeaderLayout.clusterGap
    /// Side of the glyph inside the slot, as a `GlyphButton`'s.
    static let glyphSize: CGFloat = 10

    private let style: Style
    private var indicator: GridPaneUsage.Indicator?
    private var palette: GridPalette?
    private(set) var color: RGBA = .white
    private var hovered = false
    private var pendingTip: DispatchWorkItem?
    private weak var shownTip: ChromeTipView?

    /// What hovering the indicator shows.
    var tip: String? { indicator?.tooltip }

    init(_ style: Style) {
        self.style = style
        super.init(frame: .zero)
        isHidden = true
        setAccessibilityRole(.staticText)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self
        ))
    }

    func configure(_ indicator: GridPaneUsage.Indicator?, palette: GridPalette) {
        let color = indicator?.warning == true ? palette.stateWaiting : palette.headerTextMuted
        let changed = indicator != self.indicator || color != self.color || palette != self.palette
        self.palette = palette
        guard changed else { return }
        self.indicator = indicator
        self.color = color
        setAccessibilityLabel(indicator?.tooltip)
        needsDisplay = true
        // A tip on screen follows the numbers it describes.
        if shownTip != nil { showTip() }
    }

    /// How many of the three usage bars are lit: all without a plan share,
    /// otherwise one per started third of it.
    static func litBars(percent: Double?) -> Int {
        guard let percent else { return 3 }
        guard percent > 0 else { return 0 }
        return min(3, Int((percent / 100 * 3).rounded(.up)))
    }

    // MARK: Hover

    override func mouseEntered(with _: NSEvent) {
        guard !hovered else { return }
        hovered = true
        needsDisplay = true
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.showTip() }
        }
        pendingTip = work
        DispatchQueue.main.asyncAfter(deadline: .now() + ChromeTipView.delay, execute: work)
    }

    override func mouseExited(with _: NSEvent) { endHover() }

    /// Hidden under the pointer there is no `mouseExited`.
    override func viewDidHide() {
        super.viewDidHide()
        endHover()
    }

    /// Show the tip now (the hover delay has passed, or its text changed).
    func showTip() {
        guard let palette, let tip, !tip.isEmpty, !isHiddenOrHasHiddenAncestor else {
            hideTip()
            return
        }
        shownTip = ChromeTipView.show(tip, for: self, palette: palette)
    }

    private func hideTip() {
        pendingTip?.cancel()
        pendingTip = nil
        shownTip?.dismiss(for: self)
        shownTip = nil
    }

    private func endHover() {
        hideTip()
        guard hovered else { return }
        hovered = false
        needsDisplay = true
    }

    // The indicators take the pointer for their hover only. Clicks, drags
    // and scrolling still belong to the header.
    override func mouseDown(with event: NSEvent) {
        hideTip()
        superview?.mouseDown(with: event)
    }

    override func mouseDragged(with event: NSEvent) { superview?.mouseDragged(with: event) }
    override func mouseUp(with event: NSEvent) { superview?.mouseUp(with: event) }
    override func rightMouseDown(with event: NSEvent) {
        hideTip()
        superview?.rightMouseDown(with: event)
    }

    override func scrollWheel(with event: NSEvent) { superview?.scrollWheel(with: event) }

    // MARK: Drawing

    /// Drawn in the chrome glyphs' 12×12 view box with their stroke, so the
    /// ring is as large as the maximize square and as heavy as every glyph.
    override func draw(_: NSRect) {
        guard let indicator, let ctx = NSGraphicsContext.current?.cgContext else { return }
        let side = min(UsageIndicatorView.glyphSize, bounds.width, bounds.height)
        let unit = side / 12
        let origin = CGPoint(x: (bounds.width - side) / 2, y: (bounds.height - side) / 2)
        func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: origin.x + x * unit, y: origin.y + y * unit)
        }
        // A warning keeps its colour; otherwise the glyph lifts like a button's.
        let ink = hovered && indicator.warning != true ? (palette?.headerText ?? color) : color
        let track = ink.withAlpha(0.35).cgColor
        ctx.setLineWidth(GridGlyphs.strokeWidth * unit)
        ctx.setLineCap(.round)
        switch style {
        case .ring:
            let progress = indicator.percent.map { CGFloat(min(max($0 / 100, 0), 1)) }
            let center = point(6, 6)
            let radius = 4 * unit
            ctx.setStrokeColor(track)
            ctx.strokeEllipse(in: CGRect(
                x: center.x - radius, y: center.y - radius, width: radius * 2, height: radius * 2
            ))
            ctx.setStrokeColor(ink.cgColor)
            if let progress, progress > 0 {
                ctx.addArc(center: center, radius: radius, startAngle: -.pi / 2,
                           endAngle: -.pi / 2 + 2 * .pi * progress, clockwise: false)
                ctx.strokePath()
            } else if progress == nil {
                // Unknown fill: a dash in the ring.
                ctx.move(to: point(5, 6))
                ctx.addLine(to: point(7, 6))
                ctx.strokePath()
            }
        case .meter:
            // Three rising bars; the share of the plan lights them from the left.
            let lit = UsageIndicatorView.litBars(percent: indicator.percent)
            let bars: [(x: CGFloat, top: CGFloat)] = [(2, 7.5), (6, 5), (10, 2)]
            for (index, bar) in bars.enumerated() {
                ctx.setStrokeColor(index < lit ? ink.cgColor : track)
                ctx.move(to: point(bar.x, 10))
                ctx.addLine(to: point(bar.x, bar.top))
                ctx.strokePath()
            }
        }
    }
}

// MARK: - Chrome tip

/// The hover text of a piece of native chrome, drawn by the grid itself like
/// the web's tooltips (popover fill, hairline border, 11 pt) instead of the
/// system tooltip: it appears after a short rest, follows its text while
/// shown, and never takes the pointer. One per grid, above everything.
@MainActor
final class ChromeTipView: PassiveView {
    /// Rest of the pointer before the tip shows.
    static let delay = 0.3
    private static let padding = CGSize(width: 10, height: 5) // px-2.5, py-1 around the line box
    private static let maxTextWidth: CGFloat = 340
    private static let gap: CGFloat = 6
    private static let margin: CGFloat = 4
    /// Side of an icon before the text, and its gap to the text.
    private static let iconSide: CGFloat = 11
    private static let iconGap: CGFloat = 5

    private var content = NSAttributedString()
    private(set) weak var anchor: NSView?
    /// The icon before the text, if any.
    private(set) var icon: GridGlyphs.Chrome?
    private var iconColor: RGBA = .clear
    /// Counts presentations, so a flash's end leaves a later tip alone.
    private var presentations = 0
    /// The text on screen (inspection for tests).
    var text: String { content.string }

    /// Show `text` under `anchor` for `duration`, then hide it, unless
    /// another tip took its place meanwhile. It hides even when `anchor`
    /// goes away first.
    @discardableResult
    static func flash(
        _ text: String, icon: GridGlyphs.Chrome? = nil, for anchor: NSView, palette: GridPalette,
        duration: TimeInterval
    ) -> ChromeTipView? {
        guard let tip = show(text, icon: icon, for: anchor, palette: palette) else { return nil }
        let presentation = tip.presentations
        DispatchQueue.main.asyncAfter(deadline: .now() + duration) { [weak tip] in
            MainActor.assumeIsolated {
                guard let tip, tip.presentations == presentation else { return }
                tip.anchor = nil
                tip.isHidden = true
            }
        }
        return tip
    }

    /// Show `text` under `anchor`, in the grid it belongs to; `icon` before it.
    @discardableResult
    static func show(
        _ text: String, icon: GridGlyphs.Chrome? = nil, for anchor: NSView, palette: GridPalette
    ) -> ChromeTipView? {
        var ancestor = anchor.superview
        while let view = ancestor, !(view is GridView) { ancestor = view.superview }
        guard let grid = ancestor else { return nil }
        let tip = grid.subviews.lazy.compactMap { $0 as? ChromeTipView }.first ?? {
            let view = ChromeTipView(frame: .zero)
            view.zRank = .max
            view.layer?.cornerRadius = 6
            view.layer?.borderWidth = 1
            view.layer?.shadowOpacity = 0.3
            view.layer?.shadowRadius = 6
            view.layer?.shadowOffset = CGSize(width: 0, height: 2)
            grid.addSubview(view)
            return view
        }()
        tip.present(text, icon: icon, anchor: anchor, palette: palette, in: grid)
        return tip
    }

    /// Hide the tip if it is still `anchor`'s.
    func dismiss(for anchor: NSView) {
        guard self.anchor === anchor else { return }
        self.anchor = nil
        isHidden = true
    }

    private func present(
        _ text: String, icon: GridGlyphs.Chrome?, anchor: NSView, palette: GridPalette, in grid: NSView
    ) {
        presentations += 1
        self.icon = icon
        iconColor = palette.headerText
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineSpacing = 3
        content = NSAttributedString(string: text, attributes: [
            .font: GridFonts.font(family: palette.chromeFontFamily, size: 11),
            .foregroundColor: NSColor(cgColor: palette.headerText.cgColor) ?? .white,
            .paragraphStyle: paragraph,
        ])
        let fill = palette.headerText.mixed(with: palette.pane, weight: 0.08)
        layer?.backgroundColor = fill.cgColor
        layer?.borderColor = palette.headerText.withAlpha(0.14).cgColor

        let padding = ChromeTipView.padding
        let measured = content.boundingRect(
            with: CGSize(width: ChromeTipView.maxTextWidth, height: .greatestFiniteMagnitude),
            options: [.usesLineFragmentOrigin, .usesFontLeading]
        ).size
        let iconWidth = icon == nil ? 0 : ChromeTipView.iconSide + ChromeTipView.iconGap
        let size = CGSize(
            width: measured.width.rounded(.up) + iconWidth + padding.width * 2,
            height: max(measured.height.rounded(.up), icon == nil ? 0 : ChromeTipView.iconSide)
                + padding.height * 2
        )
        // Centered under the anchor, kept inside the grid; above when there
        // is no room below.
        let target = grid.convert(anchor.bounds, from: anchor)
        let margin = ChromeTipView.margin
        let x = max(margin, min(target.midX - size.width / 2, grid.bounds.width - size.width - margin))
        var y = target.maxY + ChromeTipView.gap
        if y + size.height > grid.bounds.height - margin {
            y = max(margin, target.minY - ChromeTipView.gap - size.height)
        }
        frame = GridGeometry.snap(
            CGRect(origin: CGPoint(x: x, y: y), size: size), scale: window?.backingScaleFactor ?? 2
        )
        self.anchor = anchor
        placed = true
        isHidden = false
        needsDisplay = true
    }

    override func draw(_: NSRect) {
        let padding = ChromeTipView.padding
        var textBox = bounds.insetBy(dx: padding.width, dy: padding.height)
        if let icon {
            let side = ChromeTipView.iconSide
            GridGlyphs.draw(
                icon,
                in: CGRect(x: textBox.minX, y: (bounds.height - side) / 2, width: side, height: side),
                color: iconColor
            )
            textBox.origin.x += side + ChromeTipView.iconGap
            textBox.size.width -= side + ChromeTipView.iconGap
        }
        content.draw(with: textBox, options: [.usesLineFragmentOrigin, .usesFontLeading])
    }
}

// MARK: - Glyph button

/// A chrome button with a rounded chip behind a stroked glyph. Its `name` is its
/// tooltip and its accessibility label; VoiceOver presses it like a click.
/// Given a `tipPalette`, hovering it shows the name in the grid's own tip
/// (`ChromeTipView`, as the usage readouts do) instead of a system tooltip.
@MainActor
final class GlyphButton: GridBaseView {
    var glyph: GridGlyphs.Chrome { didSet { if glyph != oldValue { needsDisplay = true } } }
    var colors = ButtonColors(glyph: .white, hoverGlyph: .white, hoverBackground: .clear) {
        didSet { if colors != oldValue { refresh(animated: false) } }
    }

    /// Side of the glyph inside the button (`h-2.5 w-2.5`).
    var glyphSize: CGFloat = 10
    var onPress: (() -> Void)?
    /// A right-click (VoiceOver: show menu). Unset, the surrounding chrome
    /// takes the right-click for its context menu.
    var onSecondaryPress: (() -> Void)?
    /// Transition of the hover chip (`--motion-fast`).
    var transitionDuration = 0.12
    private var hovered = false
    private var pressed = false
    /// What the button does ("New tab", "Close", …).
    var name: String? {
        didSet {
            toolTip = tipPalette == nil ? name : nil
            setAccessibilityLabel(name)
        }
    }
    /// Set: hovering shows `name` in the grid's own tip; nil: as the system
    /// tooltip.
    var tipPalette: GridPalette? {
        didSet { toolTip = tipPalette == nil ? name : nil }
    }
    private var pendingTip: DispatchWorkItem?
    private(set) weak var shownTip: ChromeTipView?

    init(glyph: GridGlyphs.Chrome, cornerRadius: CGFloat) {
        self.glyph = glyph
        super.init(frame: .zero)
        setAccessibilityElement(true)
        setAccessibilityRole(.button)
        layer?.cornerRadius = cornerRadius
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self
        ))
    }

    func setHovered(_ value: Bool) {
        guard value != hovered else { return }
        hovered = value
        refresh(animated: true)
    }

    private func refresh(animated: Bool) {
        let background = hovered ? colors.hoverBackground : colors.background
        animateLayer(layer, "backgroundColor", to: background.cgColor,
                     duration: animated ? transitionDuration : 0, timing: motionEase)
        needsDisplay = true
    }

    override func mouseEntered(with _: NSEvent) {
        setHovered(true)
        guard tipPalette != nil, pendingTip == nil, shownTip == nil else { return }
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.showTip() }
        }
        pendingTip = work
        DispatchQueue.main.asyncAfter(deadline: .now() + ChromeTipView.delay, execute: work)
    }

    override func mouseExited(with _: NSEvent) {
        setHovered(false)
        hideTip()
    }

    /// Hidden under the pointer there is no `mouseExited`.
    override func viewDidHide() {
        super.viewDidHide()
        hideTip()
    }

    /// Show the hover tip now (the hover delay has passed).
    func showTip() {
        pendingTip = nil
        guard let tipPalette, let name, !name.isEmpty, !isHiddenOrHasHiddenAncestor else { return }
        shownTip = ChromeTipView.show(name, for: self, palette: tipPalette)
    }

    private func hideTip() {
        pendingTip?.cancel()
        pendingTip = nil
        shownTip?.dismiss(for: self)
        shownTip = nil
    }

    override func mouseDown(with _: NSEvent) {
        pressed = true
        // The press answers for itself (a copy flashes its own tip): the
        // hover tip goes, and comes back on the next hover only.
        hideTip()
    }

    override func mouseUp(with event: NSEvent) {
        defer { pressed = false }
        guard pressed, bounds.contains(convert(event.locationInWindow, from: nil)) else { return }
        onPress?()
    }

    override func rightMouseDown(with event: NSEvent) {
        guard let onSecondaryPress else {
            // The surrounding chrome owns the context menu.
            superview?.rightMouseDown(with: event)
            return
        }
        hideTip()
        onSecondaryPress()
    }

    override func isAccessibilityElement() -> Bool { !isHiddenOrHasHiddenAncestor }

    override func accessibilityPerformPress() -> Bool {
        guard let onPress, !isHiddenOrHasHiddenAncestor else { return false }
        onPress()
        return true
    }

    override func accessibilityPerformShowMenu() -> Bool {
        guard let onSecondaryPress, !isHiddenOrHasHiddenAncestor else { return false }
        onSecondaryPress()
        return true
    }

    override func draw(_: NSRect) {
        let side = min(glyphSize, bounds.width, bounds.height)
        let rect = CGRect(
            x: (bounds.width - side) / 2, y: (bounds.height - side) / 2, width: side, height: side)
        GridGlyphs.draw(glyph, in: rect, color: hovered ? colors.hoverGlyph : colors.glyph)
    }
}

// MARK: - Kind icon

/// A harness logo, aspect-fit in its bounds the way the web draws an SVG
/// (`xMidYMid meet`); pulses while the harness waits (scale 1 → 1.25 → 1
/// over 1.1 s, ease-in-out).
@MainActor
final class KindIconView: PassiveView {
    var image: NSImage? { didSet { if image !== oldValue { needsDisplay = true } } }
    /// The logo's view box, for its aspect ratio (default: the image's size).
    var viewBox: CGSize = .zero { didSet { if viewBox != oldValue { needsDisplay = true } } }
    private(set) var pulsing = false

    func setPulsing(_ value: Bool) {
        guard value != pulsing else { return }
        pulsing = value
        guard let layer else { return }
        if value {
            // View-backed layers scale about their origin; translate so the
            // scale is about the center, as `transform-origin: center` does.
            // (Set before the first layout: a tab's glyph is 12 pt square.)
            let side = bounds.width > 0 ? bounds.width : TabLayout.iconSize
            let center = CGPoint(x: side / 2, y: side / 2)
            var scaled = CATransform3DMakeTranslation(center.x, center.y, 0)
            scaled = CATransform3DScale(scaled, 1.25, 1.25, 1)
            scaled = CATransform3DTranslate(scaled, -center.x, -center.y, 0)
            let pulse = CAKeyframeAnimation(keyPath: "transform")
            pulse.values = [CATransform3DIdentity, scaled, CATransform3DIdentity].map { NSValue(caTransform3D: $0) }
            pulse.keyTimes = [0, 0.5, 1]
            pulse.timingFunctions = [
                CAMediaTimingFunction(name: .easeInEaseOut), CAMediaTimingFunction(name: .easeInEaseOut),
            ]
            pulse.duration = 1.1
            pulse.repeatCount = .infinity
            layer.add(pulse, forKey: "raum.pulse")
        } else {
            layer.removeAnimation(forKey: "raum.pulse")
        }
    }

    override func draw(_: NSRect) {
        guard let image else { return }
        let box = viewBox.width > 0 && viewBox.height > 0 ? viewBox : image.size
        image.draw(
            in: GlyphFit.aspectFit(box, in: bounds), from: .zero, operation: .sourceOver, fraction: 1,
            respectFlipped: true, hints: nil
        )
    }
}

// MARK: - Working dots

/// `.tab-working-dots`: three dots rolling in a wave after a working tab's
/// label, in the tab's own text tone. Each dot: 4 pt, `opacity .35` and
/// `scale(.85)` at rest, `opacity 1`, 3 pt up and `scale(1.1)` at 30 % of a
/// 1.2 s `cubic-bezier(0.4, 0, 0.2, 1)` cycle; 160 ms apart.
@MainActor
final class WorkingDotsView: PassiveView {
    static let dotSize: CGFloat = 4
    static let dotGap: CGFloat = 3
    static let padding: CGFloat = 2
    private let dots = (0 ..< 3).map { _ in CALayer() }
    var color: RGBA = .white {
        didSet { if color != oldValue { for dot in dots { dot.backgroundColor = color.cgColor } } }
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        for dot in dots {
            dot.cornerRadius = WorkingDotsView.dotSize / 2
            dot.backgroundColor = color.cgColor
            dot.opacity = 0.35
            dot.bounds = CGRect(x: 0, y: 0, width: WorkingDotsView.dotSize, height: WorkingDotsView.dotSize)
            layer?.addSublayer(dot)
        }
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for (index, dot) in dots.enumerated() {
            let x = WorkingDotsView.padding + CGFloat(index) * (WorkingDotsView.dotSize + WorkingDotsView.dotGap)
            dot.position = CGPoint(x: x + WorkingDotsView.dotSize / 2, y: newSize.height / 2)
        }
        CATransaction.commit()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        restart()
    }

    override var isHidden: Bool {
        didSet { if isHidden != oldValue { restart() } }
    }

    /// (Re)start the wave, or stop it while hidden.
    func restart() {
        let now = CACurrentMediaTime()
        for (index, dot) in dots.enumerated() {
            dot.removeAnimation(forKey: "raum.wave")
            guard !isHidden else { continue }
            let up = (layer?.contentsAreFlipped() ?? true) ? -3.0 : 3.0
            let rest = CATransform3DMakeScale(0.85, 0.85, 1)
            var peak = CATransform3DMakeTranslation(0, up, 0)
            peak = CATransform3DScale(peak, 1.1, 1.1, 1)
            let curve = CAMediaTimingFunction(controlPoints: 0.4, 0, 0.2, 1)
            let transform = CAKeyframeAnimation(keyPath: "transform")
            transform.values = [rest, peak, rest, rest].map { NSValue(caTransform3D: $0) }
            let opacity = CAKeyframeAnimation(keyPath: "opacity")
            opacity.values = [0.35, 1, 0.35, 0.35]
            for animation in [transform, opacity] {
                animation.keyTimes = [0, 0.3, 0.6, 1]
                animation.timingFunctions = [curve, curve, curve]
            }
            let group = CAAnimationGroup()
            group.animations = [transform, opacity]
            group.duration = 1.2
            group.repeatCount = .infinity
            group.beginTime = now + 0.16 * Double(index)
            group.fillMode = .backwards
            dot.transform = rest
            dot.add(group, forKey: "raum.wave")
        }
    }
}

/// Wiggle a view horizontally (0.35 s, ±5 / ±3 pt).
@MainActor
func wiggle(_ view: NSView) {
    let animation = CAKeyframeAnimation(keyPath: "transform.translation.x")
    animation.values = [0, -5, 5, -3, 3, 0]
    animation.keyTimes = [0, 0.2, 0.4, 0.6, 0.8, 1]
    animation.duration = 0.35
    animation.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
    view.layer?.add(animation, forKey: "raum.wiggle")
}

/// Pulse an unread or waiting pane ring's opacity (2.4 s a cycle).
@MainActor
func setRingPulse(_ view: NSView, on: Bool) {
    guard let layer = view.layer else { return }
    if on {
        guard layer.animation(forKey: "raum.ring") == nil else { return }
        let pulse = CABasicAnimation(keyPath: "opacity")
        pulse.fromValue = 0.85
        pulse.toValue = 1.0
        pulse.duration = 1.2
        pulse.autoreverses = true
        pulse.repeatCount = .infinity
        pulse.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
        layer.add(pulse, forKey: "raum.ring")
    } else {
        layer.removeAnimation(forKey: "raum.ring")
    }
}
