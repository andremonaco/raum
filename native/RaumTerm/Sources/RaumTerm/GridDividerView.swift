import AppKit

/// A resize handle along one pane edge, indicated by the resize cursor.
/// Dragging reports the split's new position; double-click equalizes it.
/// One handle per split represents it as a splitter in VoiceOver.
@MainActor
final class GridDividerView: GridBaseView {
    private(set) var model: GridDivider
    private(set) var representsSplit = false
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
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.cursorUpdate, .activeInKeyWindow, .inVisibleRect],
            owner: self
        ))
    }

    func configure(model: GridDivider, representsSplit: Bool) {
        self.model = model
        self.representsSplit = representsSplit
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

    private var cursor: NSCursor {
        model.orientation == .vertical ? .resizeLeftRight : .resizeUpDown
    }

    override func hitTest(_ point: NSPoint) -> NSView? {
        isInteractive ? super.hitTest(point) : nil
    }

    override func cursorUpdate(with _: NSEvent) {
        if isInteractive { cursor.set() }
    }

    func cancelResize() {
        dragStart = nil
    }

    override func viewDidHide() {
        super.viewDidHide()
        cancelResize()
    }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2 {
            dragStart = nil
            onReset(model)
            return
        }
        dragStart = (event.locationInWindow, model.rect)
        cursor.set()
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
        cancelResize()
    }
}
