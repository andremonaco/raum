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

@MainActor
final class UsageIndicatorView: GridBaseView {
    enum Style {
        case ring, meter
    }

    static let width: CGFloat = 18
    private let style: Style
    private var indicator: GridPaneUsage.Indicator?
    private(set) var color: RGBA = .white

    init(_ style: Style) {
        self.style = style
        super.init(frame: .zero)
        isHidden = true
        setAccessibilityRole(.staticText)
    }

    func configure(_ indicator: GridPaneUsage.Indicator?, palette: GridPalette) {
        let color = indicator?.warning == true ? palette.stateWaiting : palette.headerTextMuted
        guard indicator != self.indicator || color != self.color else { return }
        self.indicator = indicator
        self.color = color
        toolTip = indicator?.tooltip
        setAccessibilityLabel(indicator?.tooltip)
        needsDisplay = true
    }

    // AppKit needs each indicator in the hit test to find its tooltip.
    // Clicks, drags and scrolling still belong to the header.
    override func mouseDown(with event: NSEvent) { superview?.mouseDown(with: event) }
    override func mouseDragged(with event: NSEvent) { superview?.mouseDragged(with: event) }
    override func mouseUp(with event: NSEvent) { superview?.mouseUp(with: event) }
    override func rightMouseDown(with event: NSEvent) { superview?.rightMouseDown(with: event) }
    override func scrollWheel(with event: NSEvent) { superview?.scrollWheel(with: event) }

    override func draw(_: NSRect) {
        guard let indicator, let ctx = NSGraphicsContext.current?.cgContext else { return }
        let progress = indicator.percent.map { CGFloat(min(max($0 / 100, 0), 1)) }
        let center = CGPoint(x: bounds.midX, y: bounds.midY)
        let track = color.withAlpha(0.35).cgColor
        switch style {
        case .ring:
            let radius: CGFloat = 5
            ctx.setLineWidth(1.5)
            ctx.setLineCap(.round)
            ctx.setStrokeColor(track)
            ctx.strokeEllipse(in: CGRect(
                x: center.x - radius, y: center.y - radius, width: radius * 2, height: radius * 2
            ))
            if let progress, progress > 0 {
                ctx.setStrokeColor(color.cgColor)
                ctx.addArc(center: center, radius: radius, startAngle: -.pi / 2,
                           endAngle: -.pi / 2 + 2 * .pi * progress, clockwise: false)
                ctx.strokePath()
            } else if progress == nil {
                ctx.setFillColor(color.cgColor)
                ctx.fill(CGRect(x: center.x - 2, y: center.y - 0.5, width: 4, height: 1))
            }
        case .meter:
            ctx.setFillColor(color.cgColor)
            if let progress {
                let bar = CGRect(x: center.x - 6, y: center.y - 1.5, width: 12, height: 3)
                ctx.addPath(CGPath(
                    roundedRect: bar, cornerWidth: 1.5, cornerHeight: 1.5, transform: nil
                ))
                ctx.clip()
                ctx.setFillColor(track)
                ctx.fill(bar)
                if progress > 0 {
                    ctx.setFillColor(color.cgColor)
                    ctx.fill(CGRect(
                        x: bar.minX, y: bar.minY, width: max(1.5, bar.width * progress), height: bar.height
                    ))
                }
            } else {
                // A chart glyph for token and dollar totals without a plan denominator.
                let bars: [(offset: CGFloat, height: CGFloat)] = [(-4, 4), (0, 7), (4, 10)]
                for (offset, height) in bars {
                    let bar = CGRect(
                        x: center.x + offset - 1, y: center.y + 5 - height, width: 2, height: height
                    )
                    ctx.fill(bar)
                }
            }
        }
    }
}

// MARK: - Glyph button

/// A chrome button with a rounded chip behind a stroked glyph. Its `name` is its
/// tooltip and its accessibility label; VoiceOver presses it like a click.
@MainActor
final class GlyphButton: GridBaseView {
    var glyph: GridGlyphs.Chrome { didSet { if glyph != oldValue { needsDisplay = true } } }
    var colors = ButtonColors(glyph: .white, hoverGlyph: .white, hoverBackground: .clear) {
        didSet { if colors != oldValue { refresh(animated: false) } }
    }

    /// Side of the glyph inside the button (`h-2.5 w-2.5`).
    var glyphSize: CGFloat = 10
    var onPress: (() -> Void)?
    /// Transition of the hover chip (`--motion-fast`).
    var transitionDuration = 0.12
    private var hovered = false
    private var pressed = false
    /// What the button does ("New tab", "Close", …).
    var name: String? {
        didSet {
            toolTip = name
            setAccessibilityLabel(name)
        }
    }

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

    override func mouseEntered(with _: NSEvent) { setHovered(true) }
    override func mouseExited(with _: NSEvent) { setHovered(false) }

    override func mouseDown(with _: NSEvent) { pressed = true }

    override func mouseUp(with event: NSEvent) {
        defer { pressed = false }
        guard pressed, bounds.contains(convert(event.locationInWindow, from: nil)) else { return }
        onPress?()
    }

    override func rightMouseDown(with event: NSEvent) {
        // The surrounding chrome owns the context menu.
        superview?.rightMouseDown(with: event)
    }

    override func isAccessibilityElement() -> Bool { !isHiddenOrHasHiddenAncestor }

    override func accessibilityPerformPress() -> Bool {
        guard let onPress, !isHiddenOrHasHiddenAncestor else { return false }
        onPress()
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
