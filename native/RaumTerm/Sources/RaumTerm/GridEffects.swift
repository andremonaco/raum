import AppKit

// Views for wave 2's states: outer glows and lift shadows around a pane, the
// drop anchors, the floating tab of a tab drag, and the in-place tab rename
// field.

// MARK: - Outer shadows

/// One CSS outer `box-shadow` (`0 y blur spread color`).
struct OuterShadow: Equatable {
    var color: RGBA
    var y: CGFloat = 0
    var blur: CGFloat
    var spread: CGFloat = 0
}

/// CSS outer box-shadows around a pane's rounded frame, painted only outside
/// it as a browser paints them: the pane's inside stays untouched, so a web
/// body under a transparent pane is not tinted.
///
/// The view is the pane's bounds grown by `margin` on every side. Its shapes
/// are static and centered, so they read the same in flipped and unflipped
/// layer geometry; a frame change that resizes the pane while animating
/// hides the shadows until it lands (see `layout`).
@MainActor
final class OuterShadowView: PassiveView {
    /// Room around the pane for the largest blur and offset.
    static let margin: CGFloat = 96

    private var shadowLayers: [CALayer] = []
    private let maskLayer = CAShapeLayer()
    private(set) var shadows: [OuterShadow] = []
    private var frameSize: CGSize = .zero
    private var radius: CGFloat = -1
    private var revealGeneration = 0
    /// Whether the effect is on (it may still be fading).
    private(set) var visible = false

    override init(frame: NSRect) {
        super.init(frame: frame)
        maskLayer.fillRule = .evenOdd
        layer?.mask = maskLayer
    }

    func setShadows(_ shadows: [OuterShadow]) {
        guard shadows != self.shadows else { return }
        self.shadows = shadows
        while shadowLayers.count < shadows.count {
            let shadow = CALayer()
            shadow.shadowOffset = .zero
            layer?.addSublayer(shadow)
            shadowLayers.append(shadow)
        }
        while shadowLayers.count > shadows.count {
            shadowLayers.removeLast().removeFromSuperlayer()
        }
        updateShapes()
    }

    /// Lay the shadows out around a pane frame of `size`. With `animated` and
    /// a new size (the pane grows or shrinks inside an animation group) the
    /// static shapes cannot follow, so they hide for the group's duration and
    /// fade back in where the pane lands.
    func layout(frameSize size: CGSize, radius: CGFloat, animated: Bool) {
        guard size != frameSize || radius != self.radius else { return }
        let resized = size != frameSize && frameSize != .zero
        frameSize = size
        self.radius = radius
        updateShapes()
        guard animated, resized, visible else { return }
        let duration = NSAnimationContext.current.duration
        revealGeneration += 1
        let generation = revealGeneration
        layer?.removeAnimation(forKey: "opacity")
        alphaValue = 0
        DispatchQueue.main.asyncAfter(deadline: .now() + max(0, duration)) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.revealGeneration == generation, self.visible else { return }
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.12
                    self.animator().alphaValue = 1
                }
            }
        }
    }

    /// Turn the effect on or off.
    func setVisible(_ value: Bool, animated: Bool, duration: Double = 0.22) {
        guard value != visible else { return }
        visible = value
        // A pending reveal after a resize no longer applies.
        revealGeneration += 1
        if value { isHidden = false }
        let target: CGFloat = value ? 1 : 0
        guard animated else {
            layer?.removeAnimation(forKey: "opacity")
            alphaValue = target
            isHidden = !value
            return
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = duration
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            animator().alphaValue = target
        }
    }

    private func updateShapes() {
        guard frameSize.width > 0, frameSize.height > 0 else { return }
        let margin = OuterShadowView.margin
        let bounds = CGRect(
            x: 0, y: 0, width: frameSize.width + 2 * margin, height: frameSize.height + 2 * margin)
        let pane = CGRect(x: margin, y: margin, width: frameSize.width, height: frameSize.height)
        let r = max(0, radius)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        // Everything outside the pane, generously past the bounds so a blur
        // is never clipped.
        let mask = CGMutablePath()
        mask.addRect(bounds.insetBy(dx: -2000, dy: -2000))
        mask.addRoundedRect(in: pane, cornerWidth: min(r, pane.width / 2), cornerHeight: min(r, pane.height / 2))
        maskLayer.frame = bounds
        maskLayer.path = mask
        for (shadowLayer, shadow) in zip(shadowLayers, shadows) {
            shadowLayer.frame = bounds
            let shape = pane.insetBy(dx: -shadow.spread, dy: -shadow.spread)
            let shapeRadius = max(0, r + shadow.spread)
            if shape.width > 0, shape.height > 0 {
                shadowLayer.shadowPath = CGPath(
                    roundedRect: shape,
                    cornerWidth: min(shapeRadius, shape.width / 2),
                    cornerHeight: min(shapeRadius, shape.height / 2),
                    transform: nil
                )
            } else {
                shadowLayer.shadowPath = nil
            }
            shadowLayer.shadowColor = CGColor(srgbRed: shadow.color.r, green: shadow.color.g, blue: shadow.color.b, alpha: 1)
            shadowLayer.shadowOpacity = Float(shadow.color.a)
            // CSS blur is twice the Gaussian deviation Core Animation takes.
            shadowLayer.shadowRadius = shadow.blur / 2
            // "Down" depends on whether this layer's geometry ends up flipped.
            let down: CGFloat = shadowLayer.contentsAreFlipped() ? 1 : -1
            shadowLayer.shadowOffset = CGSize(width: 0, height: shadow.y * down)
        }
        CATransaction.commit()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        updateShapes()
    }

    /// Pulse every shadow between its own blur and opacity and `peak` (the
    /// `pane-unread-pulse` keyframes), or stop.
    func setPulse(_ peak: [OuterShadow]?) {
        for (index, shadowLayer) in shadowLayers.enumerated() {
            guard let peak, index < peak.count, index < shadows.count else {
                shadowLayer.removeAnimation(forKey: "raum.pulse")
                continue
            }
            guard shadowLayer.animation(forKey: "raum.pulse") == nil else { continue }
            let rest = shadows[index]
            let high = peak[index]
            let radius = CABasicAnimation(keyPath: "shadowRadius")
            radius.fromValue = rest.blur / 2
            radius.toValue = high.blur / 2
            let opacity = CABasicAnimation(keyPath: "shadowOpacity")
            opacity.fromValue = Float(rest.color.a)
            opacity.toValue = Float(high.color.a)
            let group = CAAnimationGroup()
            group.animations = [radius, opacity]
            group.duration = 1.2
            group.autoreverses = true
            group.repeatCount = .infinity
            group.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
            shadowLayer.add(group, forKey: "raum.pulse")
        }
    }
}

// MARK: - Lift

/// Scale `view` about its center to `scale` (1: none), animated from what is
/// on screen, or from `from` when given (a pop). Kept as a presentation-only
/// animation so AppKit, which owns a view-backed layer's model transform,
/// never resets it mid-drag. `size` is the view's size the scale is centered
/// on (default: its current size), for a view whose frame is changing;
/// `timing` defaults to `--motion-ease`.
@MainActor
func setLiftScale(
    _ view: NSView,
    _ scale: CGFloat,
    duration: Double,
    from: CGFloat? = nil,
    size: CGSize? = nil,
    timing: CAMediaTimingFunction? = nil
) {
    guard let layer = view.layer else { return }
    let size = size ?? view.bounds.size
    func transform(_ scale: CGFloat) -> CATransform3D {
        guard scale != 1 else { return CATransform3DIdentity }
        var transform = CATransform3DMakeTranslation(size.width / 2, size.height / 2, 0)
        transform = CATransform3DScale(transform, scale, scale, 1)
        return CATransform3DTranslate(transform, -size.width / 2, -size.height / 2, 0)
    }
    let current = from.map(transform) ?? layer.presentation()?.transform ?? layer.transform
    let animation = CABasicAnimation(keyPath: "transform")
    animation.fromValue = NSValue(caTransform3D: current)
    animation.toValue = NSValue(caTransform3D: transform(scale))
    animation.duration = max(duration, 0.001)
    animation.timingFunction = timing ?? motionEase
    animation.fillMode = .forwards
    animation.isRemovedOnCompletion = false
    layer.add(animation, forKey: "raum.lift")
}

// MARK: - Drop anchors

/// A grip pill on a drop boundary (`.drop-anchor`): a solid pill with three
/// grip dots, revealed with a quick scale-up.
@MainActor
final class DropAnchorView: PassiveView {
    private var vertical = true
    private var dot: RGBA = .white

    func configure(anchor: DropAnchor, palette: GridPalette) {
        vertical = anchor.vertical
        let foreground = palette.headerText
        layer?.cornerRadius = min(anchor.rect.width, anchor.rect.height) / 2
        // `color-mix(in oklab, var(--foreground) 16%, var(--background))`.
        layer?.backgroundColor = foreground.mixed(with: palette.canvas, weight: 0.16).cgColor
        layer?.borderWidth = 1
        layer?.borderColor = foreground.withAlpha(0.36).cgColor
        layer?.shadowColor = CGColor(srgbRed: 0, green: 0, blue: 0, alpha: 1)
        layer?.shadowOpacity = 0.6
        layer?.shadowRadius = 3
        layer?.shadowOffset = CGSize(width: 0, height: (layer?.contentsAreFlipped() ?? false) ? 3 : -3)
        dot = foreground.withAlpha(0.72)
        needsDisplay = true
    }

    func reveal() {
        guard let layer else { return }
        let size = bounds.size
        var small = CATransform3DMakeTranslation(size.width / 2, size.height / 2, 0)
        small = CATransform3DScale(small, 0.4, 0.4, 1)
        small = CATransform3DTranslate(small, -size.width / 2, -size.height / 2, 0)
        let scale = CABasicAnimation(keyPath: "transform")
        scale.fromValue = NSValue(caTransform3D: small)
        scale.toValue = NSValue(caTransform3D: CATransform3DIdentity)
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 0
        fade.toValue = 1
        let group = CAAnimationGroup()
        group.animations = [scale, fade]
        group.duration = 0.3
        group.timingFunction = CAMediaTimingFunction(controlPoints: 0.16, 1, 0.3, 1)
        layer.add(group, forKey: "raum.reveal")
    }

    override func draw(_: NSRect) {
        // Three 3 px dots, 4 px apart, along the pill.
        let side: CGFloat = 3, spacing: CGFloat = 4
        let run = side * 3 + spacing * 2
        (NSColor(cgColor: dot.cgColor) ?? .white).setFill()
        for index in 0 ..< 3 {
            let offset = CGFloat(index) * (side + spacing)
            let rect = vertical
                ? CGRect(x: (bounds.width - side) / 2, y: (bounds.height - run) / 2 + offset, width: side, height: side)
                : CGRect(x: (bounds.width - run) / 2 + offset, y: (bounds.height - side) / 2, width: side, height: side)
            NSBezierPath(ovalIn: rect).fill()
        }
    }
}

// MARK: - Floating tab

/// The tab under the pointer during a tab drag: a copy of the tab on the
/// header's fill, lifted with the dragged pane's ring and a soft shadow.
@MainActor
final class TabGhostView: PassiveView {
    let tabId: String

    init(tab: TabView, fill: RGBA, palette: GridPalette) {
        tabId = tab.tabId
        super.init(frame: CGRect(origin: .zero, size: tab.bounds.size))
        layer?.cornerRadius = 6
        layer?.backgroundColor = fill.cgColor
        layer?.borderWidth = 1
        layer?.borderColor = palette.accent.withAlpha(0.55).cgColor
        layer?.shadowColor = CGColor(srgbRed: 0, green: 0, blue: 0, alpha: 1)
        layer?.shadowOpacity = 0.5
        layer?.shadowRadius = 8
        layer?.shadowOffset = CGSize(width: 0, height: -6)
        if let copy = tab.makeGhostCopy() {
            copy.frame = CGRect(origin: .zero, size: tab.bounds.size)
            addSubview(copy)
        }
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let layer {
            layer.shadowOffset = CGSize(width: 0, height: layer.contentsAreFlipped() ? 6 : -6)
        }
    }
}

// MARK: - Rename field

/// The in-place editor of a tab label (`tab-item.tsx`'s rename `<input>`:
/// `h-4 w-28 rounded-sm border bg-background px-1 text-[10px]`). Enter
/// commits, Escape cancels, leaving the field commits.
@MainActor
final class RenameEditor: GridBaseView, NSTextFieldDelegate {
    static let width: CGFloat = 112
    static let height: CGFloat = 16

    let field = NSTextField(frame: .zero)
    var onCommit: (String) -> Void = { _ in }
    var onCancel: () -> Void = {}
    private var finished = false

    init(text: String, font: NSFont, palette: GridPalette) {
        super.init(frame: .zero)
        layer?.cornerRadius = 2
        layer?.borderWidth = 1
        // Focused the whole time it exists: `focus:border-ring`.
        layer?.borderColor = palette.headerTextMuted.cgColor
        layer?.backgroundColor = palette.canvas.cgColor
        field.stringValue = text
        field.font = font
        field.textColor = NSColor(cgColor: palette.headerText.cgColor)
        field.isBordered = false
        field.isBezeled = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.isEditable = true
        field.isSelectable = true
        field.usesSingleLineMode = true
        field.lineBreakMode = .byClipping
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        field.delegate = self
        addSubview(field)
    }

    var isFinished: Bool { finished }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        // px-1, vertically centered on the text's line height.
        let lineHeight = ceil((field.font?.ascender ?? 8) - (field.font?.descender ?? -2) + 1)
        field.frame = CGRect(
            x: 4, y: max(0, (newSize.height - lineHeight) / 2),
            width: max(0, newSize.width - 8), height: min(lineHeight, newSize.height)
        )
    }

    /// Take the keyboard with the text selected.
    func focus(caret: RGBA) {
        guard let window else { return }
        window.makeFirstResponder(field)
        field.currentEditor()?.selectAll(nil)
        (field.currentEditor() as? NSTextView)?.insertionPointColor = NSColor(cgColor: caret.cgColor)
    }

    func control(_: NSControl, textView _: NSTextView, doCommandBy selector: Selector) -> Bool {
        if selector == #selector(NSResponder.insertNewline(_:)) {
            finish(commit: true)
            return true
        }
        if selector == #selector(NSResponder.cancelOperation(_:)) {
            finish(commit: false)
            return true
        }
        return false
    }

    func controlTextDidEndEditing(_: Notification) {
        finish(commit: true)
    }

    /// End editing once: commit the text or cancel.
    func finish(commit: Bool) {
        guard !finished else { return }
        finished = true
        if commit {
            onCommit(field.stringValue)
        } else {
            onCancel()
        }
    }
}
