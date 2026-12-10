import AppKit

/// A resize handle, indicated by the resize cursor (which the grid sets:
/// `GridView.updatePointerCursor`). Along a pane edge it moves one split;
/// where splits of both orientations meet it moves all of them (`moves`), in
/// any direction. Dragging reports each split's new position; double-click
/// equalizes them. One handle per split represents it as a splitter in
/// VoiceOver.
@MainActor
final class GridDividerView: GridBaseView {
    private(set) var model: GridDivider
    /// Every split a drag moves: `model`, and at a junction the ones it meets.
    private(set) var moves: [GridDivider]
    private(set) var representsSplit = false
    /// Where a drag began: pointer in window coordinates, and each moved
    /// divider's rect then, by id.
    private var dragStart: (pointer: CGPoint, rects: [String: LayoutRect])?
    var shown = false
    var targetFrame: CGRect = .zero
    /// Grid size in points, for converting a drag to layout units.
    var gridSize: CGSize = .zero
    var onMove: (GridDivider, Double) -> Void = { _, _ in }
    var onReset: (GridDivider) -> Void = { _ in }
    /// A drag ended (the pointer may be anywhere by now).
    var onRelease: (NSEvent) -> Void = { _ in }

    init(model: GridDivider) {
        self.model = model
        moves = [model]
        super.init(frame: .zero)
        setAccessibilityRole(.splitter)
    }

    func configure(model: GridDivider, representsSplit: Bool) {
        self.model = model
        moves = [model]
        self.representsSplit = representsSplit
    }

    /// A junction handle: it moves every one of `dividers`.
    func configure(junction dividers: [GridDivider]) {
        guard let first = dividers.first else { return }
        model = first
        moves = dividers
        representsSplit = false
    }

    var isJunction: Bool { moves.count > 1 }
    var isResizing: Bool { dragStart != nil }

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

    var cursor: NSCursor {
        if isJunction { return GridDividerView.moveCursor }
        return model.orientation == .vertical ? .resizeLeftRight : .resizeUpDown
    }

    /// Four arrows, for a junction: AppKit has no public cursor for it.
    static let moveCursor: NSCursor = {
        let size = NSSize(width: 22, height: 22)
        let config = NSImage.SymbolConfiguration(pointSize: 14, weight: .bold)
        guard let symbol = NSImage(
            systemSymbolName: "arrow.up.and.down.and.arrow.left.and.right", accessibilityDescription: nil
        )?.withSymbolConfiguration(config) else { return .openHand }
        func tinted(_ color: NSColor) -> NSImage {
            NSImage(size: symbol.size, flipped: false) { rect in
                symbol.draw(in: rect)
                color.set()
                rect.fill(using: .sourceAtop)
                return true
            }
        }
        let black = tinted(.black), white = tinted(.white)
        let image = NSImage(size: size, flipped: false) { rect in
            let origin = CGPoint(x: (rect.width - symbol.size.width) / 2, y: (rect.height - symbol.size.height) / 2)
            // A white rim, as the system resize cursors have.
            for dx in [-1.0, 0, 1.0] {
                for dy in [-1.0, 0, 1.0] where dx != 0 || dy != 0 {
                    white.draw(at: CGPoint(x: origin.x + dx, y: origin.y + dy), from: .zero,
                               operation: .sourceOver, fraction: 1)
                }
            }
            black.draw(at: origin, from: .zero, operation: .sourceOver, fraction: 1)
            return true
        }
        return NSCursor(image: image, hotSpot: NSPoint(x: size.width / 2, y: size.height / 2))
    }()

    override func hitTest(_ point: NSPoint) -> NSView? {
        isInteractive ? super.hitTest(point) : nil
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
            for divider in moves { onReset(divider) }
            return
        }
        dragStart = (event.locationInWindow, Dictionary(moves.map { ($0.id, $0.rect) }) { first, _ in first })
        cursor.set()
    }

    override func mouseDragged(with event: NSEvent) {
        guard let start = dragStart else { return }
        for divider in moves {
            guard let rect = start.rects[divider.id] else { continue }
            // Window coordinates: x grows right, y grows up; layout y grows down.
            let delta = divider.orientation == .vertical
                ? event.locationInWindow.x - start.pointer.x
                : start.pointer.y - event.locationInWindow.y
            let extent = divider.orientation == .vertical ? gridSize.width : gridSize.height
            let position = GridGeometry.dividerPosition(
                startRect: rect, orientation: divider.orientation,
                pointerDelta: Double(delta), gridExtent: Double(extent)
            )
            onMove(divider, position)
        }
    }

    override func mouseUp(with event: NSEvent) {
        cancelResize()
        onRelease(event)
    }
}
