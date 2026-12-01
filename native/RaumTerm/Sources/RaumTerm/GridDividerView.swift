import AppKit

/// A split boundary's hit area with its grip line (`.pane-divider`): a short
/// centered grip at rest that blooms into an accent filament on hover and
/// stays lit while dragged. Dragging reports the boundary's new position;
/// double-click equalizes the split.
@MainActor
final class GridDividerView: GridBaseView {
    private(set) var model: GridDivider
    private let grip = CALayer()
    private var palette: GridPalette?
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
        grip.cornerRadius = 0.75
        grip.shadowOffset = .zero
        layer?.addSublayer(grip)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseEnteredAndExited, .cursorUpdate, .activeAlways, .inVisibleRect],
            owner: self
        ))
    }

    func configure(model: GridDivider, palette: GridPalette) {
        self.model = model
        self.palette = palette
        updateGrip(animated: false)
    }

    func layoutContents(size _: CGSize, animated _: Bool) {
        updateGrip(animated: false)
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
            : hovered ? palette.accent.withAlpha(0.7) : palette.dividerIdle
        CATransaction.begin()
        if animated {
            CATransaction.setAnimationDuration(0.22)
            CATransaction.setAnimationTimingFunction(CAMediaTimingFunction(controlPoints: 0.2, 0.9, 0.25, 1))
        } else {
            CATransaction.setDisableActions(true)
        }
        grip.frame = DividerGrip.rect(in: bounds.size, orientation: model.orientation, expanded: lit)
        grip.backgroundColor = color.cgColor
        grip.shadowColor = palette.accent.cgColor
        grip.shadowOpacity = lit ? (dragging ? 0.6 : 0.45) : 0
        grip.shadowRadius = dragging ? 5 : 3
        CATransaction.commit()
    }

    override func cursorUpdate(with _: NSEvent) { cursor.set() }

    override func mouseEntered(with _: NSEvent) {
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
