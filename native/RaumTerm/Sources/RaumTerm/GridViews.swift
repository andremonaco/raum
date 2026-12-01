import AppKit
import CoreText

// Building blocks of the grid's chrome.
//
// Everything is layer-backed and positioned explicitly (no autoresizing, no
// Auto Layout): the grid computes every frame from the snapshot, and sets the
// frames through `animator()` inside one `NSAnimationContext` group when a
// snapshot animates, so frame, header, tabs and terminal move together.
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

/// `--motion-ease`, the web chrome's settle curve.
let motionEase = CAMediaTimingFunction(controlPoints: 0.2, 0.9, 0.25, 1)

/// Remove the frame animations AppKit added to `view` and its grid
/// descendants, keeping the grid's own named ones (`raum.*`: pulses, color
/// transitions). Used before a frame is set directly while it was animating.
@MainActor
func cancelFrameAnimations(_ view: NSView) {
    if let layer = view.layer {
        for key in layer.animationKeys() ?? [] where !key.hasPrefix("raum.") {
            layer.removeAnimation(forKey: key)
        }
    }
    for child in view.subviews where child is GridBaseView {
        cancelFrameAnimations(child)
    }
}

// MARK: - Label

/// One line of chrome text, truncated with an ellipsis, vertically centered
/// on its baseline the way CSS centers a `leading-none` line box.
@MainActor
final class LabelView: PassiveView {
    var text = "" { didSet { if text != oldValue { needsDisplay = true } } }
    var font: NSFont = .systemFont(ofSize: 10) { didSet { if font != oldValue { needsDisplay = true } } }
    var color: RGBA = .white { didSet { if color != oldValue { needsDisplay = true } } }
    /// Letter spacing in points (`tracking-wide` is 0.025em).
    var kern: CGFloat = 0 { didSet { if kern != oldValue { needsDisplay = true } } }
    var alignment: CTTextAlignment = .left { didSet { if alignment != oldValue { needsDisplay = true } } }

    override init(frame: NSRect) {
        super.init(frame: frame)
        layerContentsPlacement = .left
        layer?.masksToBounds = true
    }

    override func setFrameSize(_ newSize: NSSize) {
        if newSize != frame.size { needsDisplay = true }
        super.setFrameSize(newSize)
    }

    override func draw(_: NSRect) {
        guard !text.isEmpty, bounds.width > 0,
              let context = NSGraphicsContext.current?.cgContext
        else { return }
        let attributes: [NSAttributedString.Key: Any] = [
            .font: font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): color.cgColor,
            .kern: kern,
        ]
        let full = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attributes))
        let fullWidth = CGFloat(CTLineGetTypographicBounds(full, nil, nil, nil))
        var line = full
        if fullWidth > bounds.width {
            let ellipsis = CTLineCreateWithAttributedString(
                NSAttributedString(string: "\u{2026}", attributes: attributes))
            line = CTLineCreateTruncatedLine(full, Double(bounds.width), .end, ellipsis) ?? full
        }
        let width = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
        let x: CGFloat = switch alignment {
        case .center: max(0, (bounds.width - width) / 2)
        case .right: max(0, bounds.width - width)
        default: 0
        }
        // Flipped view: y grows downward. CSS centers the line box, so the
        // baseline sits half the (ascender − |descender|) below the middle.
        let scale = window?.backingScaleFactor ?? 2
        let baseline = ((bounds.midY + (font.ascender + font.descender) / 2) * scale).rounded() / scale
        context.saveGState()
        context.textMatrix = CGAffineTransform(scaleX: 1, y: -1)
        context.textPosition = CGPoint(x: x, y: baseline)
        CTLineDraw(line, context)
        context.restoreGState()
    }
}

// MARK: - Glyph button

/// A header button (`ChromeButton` / the `+` / a tab's close): a rounded hover
/// chip behind a stroked glyph.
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

    init(glyph: GridGlyphs.Chrome, cornerRadius: CGFloat) {
        self.glyph = glyph
        super.init(frame: .zero)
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
        let background = hovered ? colors.hoverBackground : .clear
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
        // The header owns the context menu, not its buttons.
        superview?.rightMouseDown(with: event)
    }

    override func draw(_: NSRect) {
        let side = min(glyphSize, bounds.width, bounds.height)
        let rect = CGRect(
            x: (bounds.width - side) / 2, y: (bounds.height - side) / 2, width: side, height: side)
        GridGlyphs.draw(glyph, in: rect, color: hovered ? colors.hoverGlyph : colors.glyph)
    }
}

// MARK: - Kind icon

/// The harness glyph of a tab; pulses while the harness works or waits
/// (`.harness-pulse`: scale 1 → 1.25 → 1 over 1.1 s, ease-in-out).
@MainActor
final class KindIconView: PassiveView {
    var image: NSImage? { didSet { if image !== oldValue { needsDisplay = true } } }
    private(set) var pulsing = false

    func setPulsing(_ value: Bool) {
        guard value != pulsing else { return }
        pulsing = value
        guard let layer else { return }
        if value {
            // View-backed layers scale about their origin; translate so the
            // scale is about the center, as `transform-origin: center` does.
            // The icon is always `TabLayout.iconSize` square.
            let center = CGPoint(x: TabLayout.iconSize / 2, y: TabLayout.iconSize / 2)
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
        image?.draw(
            in: bounds, from: .zero, operation: .sourceOver, fraction: 1,
            respectFlipped: true, hints: nil
        )
    }
}

/// Wiggle a view horizontally (`.wiggle`: 0.35 s, ±5 / ±3 px).
@MainActor
func wiggle(_ view: NSView) {
    let animation = CAKeyframeAnimation(keyPath: "transform.translation.x")
    animation.values = [0, -5, 5, -3, 3, 0]
    animation.keyTimes = [0, 0.2, 0.4, 0.6, 0.8, 1]
    animation.duration = 0.35
    animation.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
    view.layer?.add(animation, forKey: "raum.wiggle")
}

/// Pulse an unread pane ring's opacity (`pane-unread-pulse`, 2.4 s).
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
