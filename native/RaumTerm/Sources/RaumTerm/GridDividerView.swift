import AppKit

/// A resize handle along one pane edge. Its grip lights on hover or drag.
/// Dragging reports the split's new position; double-click equalizes it.
/// One handle per split represents it as a splitter in VoiceOver.
@MainActor
final class GridDividerView: GridBaseView {
    private(set) var model: GridDivider
    private let grip = CALayer()
    private var palette: GridPalette?
    private var side: DividerEdgeSide = .leading
    private(set) var representsSplit = false
    private var hovered = false
    private var dragging = false
    /// Where a drag began: pointer in window coordinates, divider rect then.
    private var dragStart: (pointer: CGPoint, rect: LayoutRect)?
    var shown = false
    var targetFrame: CGRect = .zero
    /// Grid size in points, for converting a drag to layout units.
    var gridSize: CGSize = .zero
    var onMove: (GridDivider, Double) -> Void = { _, _ in }
    var onReset: (GridDivider) -> Void = { _ in }

    init(model: GridDivider) {
        self.model = model
        super.init(frame: .zero)
        setAccessibilityRole(.splitter)
        grip.cornerRadius = 0.75
        grip.shadowOffset = .zero
        layer?.addSublayer(grip)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseEnteredAndExited, .cursorUpdate, .activeAlways, .inVisibleRect],
            owner: self
        ))
    }

    func configure(model: GridDivider, side: DividerEdgeSide, representsSplit: Bool, palette: GridPalette) {
        self.model = model
        self.side = side
        self.representsSplit = representsSplit
        self.palette = palette
        updateGrip(animated: false)
    }

    // MARK: Accessibility

    /// One increment or decrement: 2 % of the grid along the divider's axis.
    static let keyStep = GridGeometry.layoutUnit * 0.02

    private var isInteractive: Bool { shown && !isHiddenOrHasHiddenAncestor && alphaValue > 0.5 }

    override func isAccessibilityElement() -> Bool { representsSplit && isInteractive }

    override func accessibilityLabel() -> String? {
        model.orientation == .vertical ? "Resize columns" : "Resize rows"
    }

    override func accessibilityOrientation() -> NSAccessibilityOrientation {
        model.orientation == .vertical ? .vertical : .horizontal
    }

    override func accessibilityValue() -> Any? {
        NSNumber(value: (model.position / GridGeometry.layoutUnit * 100).rounded())
    }

    override func accessibilityMinValue() -> Any? { NSNumber(value: 0) }
    override func accessibilityMaxValue() -> Any? { NSNumber(value: 100) }

    override func accessibilityPerformIncrement() -> Bool { nudge(by: GridDividerView.keyStep) }
    override func accessibilityPerformDecrement() -> Bool { nudge(by: -GridDividerView.keyStep) }

    private func nudge(by delta: Double) -> Bool {
        guard isAccessibilityElement() else { return false }
        onMove(model, min(max(model.position + delta, 0), GridGeometry.layoutUnit))
        return true
    }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        updateGrip(animated: false)
    }

    private var cursor: NSCursor {
        model.orientation == .vertical ? .resizeLeftRight : .resizeUpDown
    }

    private func updateGrip(animated: Bool) {
        guard let palette else { return }
        let lit = hovered || dragging
        let color: RGBA = dragging
            ? palette.accent.withAlpha(0.95)
            : palette.accent.withAlpha(hovered ? 0.7 : 0)
        CATransaction.begin()
        if animated {
            CATransaction.setAnimationDuration(0.22)
            CATransaction.setAnimationTimingFunction(motionEase)
        } else {
            CATransaction.setDisableActions(true)
        }
        grip.frame = DividerGrip.rect(in: bounds.size, orientation: model.orientation, side: side, expanded: lit)
        grip.backgroundColor = color.cgColor
        grip.shadowColor = palette.accent.cgColor
        grip.shadowOpacity = lit ? (dragging ? 0.6 : 0.45) : 0
        grip.shadowRadius = dragging ? 5 : 3
        CATransaction.commit()
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        isInteractive ? super.hitTest(point) : nil
    }

    override func cursorUpdate(with _: NSEvent) {
        if isInteractive { cursor.set() }
    }

    /// Forget the pointer: a divider hidden or stepped aside under it never
    /// hears it leave, and must not come back lit.
    func resetHover() {
        guard hovered || dragging else { return }
        hovered = false
        dragging = false
        dragStart = nil
        updateGrip(animated: false)
    }

    override func viewDidHide() {
        super.viewDidHide()
        resetHover()
    }

    /// Whether the grip is lit (inspection for tests).
    var isLit: Bool { hovered || dragging }

    override func mouseEntered(with _: NSEvent) {
        guard isInteractive else { return }
        hovered = true
        updateGrip(animated: true)
    }

    override func mouseExited(with _: NSEvent) {
        hovered = false
        updateGrip(animated: true)
    }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2 {
            dragStart = nil
            onReset(model)
            return
        }
        dragStart = (event.locationInWindow, model.rect)
        dragging = true
        cursor.set()
        updateGrip(animated: true)
    }

    override func mouseDragged(with event: NSEvent) {
        guard let start = dragStart else { return }
        // Window coordinates: x grows right, y grows up; layout y grows down.
        let delta = model.orientation == .vertical
            ? event.locationInWindow.x - start.pointer.x
            : start.pointer.y - event.locationInWindow.y
        let extent = model.orientation == .vertical ? gridSize.width : gridSize.height
        let position = GridGeometry.dividerPosition(
            startRect: start.rect, orientation: model.orientation,
            pointerDelta: Double(delta), gridExtent: Double(extent)
        )
        onMove(model, position)
    }

    override func mouseUp(with _: NSEvent) {
        dragStart = nil
        dragging = false
        updateGrip(animated: true)
    }
}
