import AppKit

// Views for a pane's edge (its box-shadow looks: outer shadows and rings),
// the floating tab of a tab drag, and the in-place tab rename field.

// MARK: - Outer shadows

/// CSS outer box-shadows around a pane's rounded frame, painted only outside
/// it as a browser paints them: the pane's inside stays untouched, so a web
/// body under a transparent pane is not tinted.
///
/// The view is the pane's bounds grown by `margin` on every side. Its shapes
/// are paths; when the pane resizes in a motion they move on that motion's
/// clock and curve, so the shadow follows the frame instead of blinking out
/// while it moves.
@MainActor
final class OuterShadowView: PassiveView {
    /// Room around the pane for the largest blur and offset.
    static let margin: CGFloat = 96

    private var shadowLayers: [CALayer] = []
    private let maskLayer = CAShapeLayer()
    private(set) var shadows: [OuterShadow] = []
    private var frameSize: CGSize = .zero
    private var radius: CGFloat = -1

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
        updateShapes(timing: nil, start: 0)
    }

    /// Lay the shadows out around a pane frame of `size`. With `timing`, the
    /// shapes move there on it, starting at `start` (the frame's motion).
    func layout(frameSize size: CGSize, radius: CGFloat, timing: MotionTiming? = nil, start: CFTimeInterval = 0) {
        guard size != frameSize || radius != self.radius else { return }
        let resized = frameSize != .zero
        frameSize = size
        self.radius = radius
        updateShapes(timing: resized ? timing : nil, start: start)
    }

    private func updateShapes(timing: MotionTiming?, start: CFTimeInterval) {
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
        mask.addRect(CGRect(x: -2000, y: -2000, width: 4000 + 2 * margin, height: 4000 + 2 * margin))
        mask.addRoundedRect(in: pane, cornerWidth: min(r, pane.width / 2), cornerHeight: min(r, pane.height / 2))
        maskLayer.frame = bounds
        setPath(mask, on: maskLayer, keyPath: "path", timing: timing, start: start)
        for (shadowLayer, shadow) in zip(shadowLayers, shadows) {
            shadowLayer.frame = bounds
            let shape = pane.insetBy(dx: -shadow.spread, dy: -shadow.spread)
            let shapeRadius = max(0, r + shadow.spread)
            let path: CGPath? = shape.width > 0 && shape.height > 0
                ? CGPath(
                    roundedRect: shape,
                    cornerWidth: min(shapeRadius, shape.width / 2),
                    cornerHeight: min(shapeRadius, shape.height / 2),
                    transform: nil
                )
                : nil
            setPath(path, on: shadowLayer, keyPath: "shadowPath", timing: timing, start: start)
            shadowLayer.shadowColor = CGColor(
                srgbRed: shadow.color.r, green: shadow.color.g, blue: shadow.color.b, alpha: 1)
            shadowLayer.shadowOpacity = Float(shadow.color.a)
            // CSS blur is twice the Gaussian deviation Core Animation takes.
            shadowLayer.shadowRadius = shadow.blur / 2
            // "Down" depends on whether this layer's geometry ends up flipped.
            let down: CGFloat = shadowLayer.contentsAreFlipped() ? 1 : -1
            shadowLayer.shadowOffset = CGSize(width: shadow.x, height: shadow.y * down)
        }
        CATransaction.commit()
    }

    /// Set a path, moving there from what is drawn now when `timing` says so.
    private func setPath(_ path: CGPath?, on layer: CALayer, keyPath: String, timing: MotionTiming?, start: CFTimeInterval) {
        let current = layer.presentation()?.value(forKeyPath: keyPath) ?? layer.value(forKeyPath: keyPath)
        layer.setValue(path, forKeyPath: keyPath)
        guard let timing, timing.duration > 0, let current, path != nil else {
            layer.removeAnimation(forKey: "raum.shape")
            return
        }
        let animation = CABasicAnimation(keyPath: keyPath)
        animation.fromValue = current
        animation.toValue = path
        animation.duration = timing.duration
        animation.beginTime = start
        animation.fillMode = .backwards
        animation.timingFunction = MotionLayers.timingFunction(timing.curve)
        layer.add(animation, forKey: "raum.shape")
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        updateShapes(timing: nil, start: 0)
    }

    /// The shapes are moving with the pane's frame (inspection for tests).
    var isReshaping: Bool { maskLayer.animation(forKey: "raum.shape") != nil }

    /// Pulse every shadow between its own blur and opacity and `peak` (the
    /// unread glow), or stop.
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

// MARK: - Rings

/// The rings of one pane look (`PaneRing`), each a rounded border
/// concentric with the pane (`RingGeometry`). Ring views are grid views, so
/// they move with the pane's frame motion like everything else it lays out.
@MainActor
final class RingSetView: PassiveView {
    private var ringViews: [PassiveView] = []
    private(set) var rings: [PaneRing] = []
    private var paneRadius: CGFloat = 0

    func configure(rings: [PaneRing], paneRadius: CGFloat) {
        self.rings = rings
        self.paneRadius = paneRadius
        while ringViews.count < rings.count {
            let view = PassiveView(frame: .zero)
            addSubview(view)
            ringViews.append(view)
        }
        while ringViews.count > rings.count {
            ringViews.removeLast().removeFromSuperview()
        }
        for (view, ring) in zip(ringViews, rings) {
            view.layer?.borderWidth = ring.width
            view.layer?.borderColor = ring.color.cgColor
            view.layer?.cornerRadius = RingGeometry.radius(ring, paneRadius: paneRadius)
            setRingPulse(view, on: ring.pulses)
        }
    }

    /// Place the rings around a pane of `size` (this view is the pane's
    /// bounds; rings outside it are not clipped).
    func layout(paneSize size: CGSize) {
        for (view, ring) in zip(ringViews, rings) {
            place(view, RingGeometry.frame(ring, paneSize: size), animated: false)
        }
    }

    /// Stop the pulses of a look that is not shown.
    func stopPulses() {
        for view in ringViews { setRingPulse(view, on: false) }
    }

    /// Every ring moves with the pane's frame (inspection for tests).
    var ringsMove: Bool {
        ringViews.allSatisfy { view in
            view.layer?.animationKeys()?.contains { $0.hasPrefix(MotionLayers.keyPrefix) } ?? false
        }
    }

    /// The ring views (inspection for tests).
    var ringFrames: [CGRect] { ringViews.map(\.frame) }
    var ringRadii: [CGFloat] { ringViews.map { $0.layer?.cornerRadius ?? 0 } }
}

// MARK: - Floating tab

/// The tab under the pointer during a tab drag: a copy of the tab on the
/// header's fill, lifted with the dragged pane's ring and a soft shadow.
@MainActor
final class TabGhostView: PassiveView {
    init(tab: TabView, fill: RGBA, palette: GridPalette) {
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

/// The in-place editor of a tab label (16 pt tall, 112 pt wide, rounded,
/// bordered, 4 pt inset). Enter commits, Escape cancels, leaving the field
/// commits.
@MainActor
final class RenameEditor: GridBaseView, NSTextFieldDelegate {
    static let width: CGFloat = 112
    static let height: CGFloat = 16

    let field = RenameField(frame: .zero)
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

/// The rename field's text field. Its editor takes no files: a file dragged
/// over a tab being renamed is refused, never pasted into the label.
@MainActor
final class RenameField: NSTextField {
    override class var cellClass: AnyClass? {
        get { RenameFieldCell.self }
        set { super.cellClass = newValue }
    }
}

/// Edits with a `RenameFieldEditor` of its own instead of the window's
/// shared field editor.
@MainActor
final class RenameFieldCell: NSTextFieldCell {
    private var editor: RenameFieldEditor?

    override func fieldEditor(for _: NSView) -> NSTextView? {
        if let editor { return editor }
        let made = RenameFieldEditor(frame: .zero)
        made.isFieldEditor = true
        editor = made
        return made
    }
}

/// A field editor that refuses drags of files (file URLs or promises),
/// whatever else they carry, and does not register for them.
@MainActor
final class RenameFieldEditor: NSTextView {
    override var acceptableDragTypes: [NSPasteboard.PasteboardType] {
        super.acceptableDragTypes.filter {
            !GridView.fileDragTypes.contains($0) && $0.rawValue != "NSFilenamesPboardType"
        }
    }

    override func dragOperation(for dragInfo: NSDraggingInfo, type: NSPasteboard.PasteboardType) -> NSDragOperation {
        GridView.isFileDrag(dragInfo) ? [] : super.dragOperation(for: dragInfo, type: type)
    }
}
