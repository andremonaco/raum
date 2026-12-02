import CoreGraphics
import Foundation

// Pure geometry of the grid's drag and drop. No AppKit: everything here is
// unit-tested. Points are grid points with a top-left origin (the web's),
// like `GridGeometry`.
//
// The zone rules were ported from the web grid's drag (contract 5 of
// `native/PLAN.md`); this file is now their only copy. A pane's interior is
// "no landing": there is no `center` zone.

/// Where a dragged pane or tab lands on its target (the `zone` of
/// `pane-drop`, `tab-detach` and `drag-hover`).
enum DropZone: String, Equatable, CaseIterable {
    case left, right, top, bottom
}

/// A drop target: an edge of a pane, or an edge of the grid itself
/// (`pane == nil`, which wraps the whole layout).
struct DropTarget: Equatable {
    var pane: String?
    var zone: DropZone
}

/// A pane as a drop candidate: its layout rect projected onto the grid with
/// no gap inset, so a gutter belongs to the pane beside it.
struct DropCandidate: Equatable {
    var id: String
    var rect: CGRect
}

/// The root split of the layout, read from the snapshot's dividers.
struct RootSplit: Equatable {
    /// The root's children sit side by side (its dividers are vertical lines).
    var vertical: Bool
    var children: Int
}

enum DropZones {
    // The zone metrics (CSS px = grid points).

    /// A pane's edge band on entry, as a fraction of its width or height…
    static let edgeEnterFraction: CGFloat = 0.15
    /// …capped at 32 px, so the interior of a wide pane dominates.
    static let maxEdgeBand: CGFloat = 32
    /// Once on an edge, the pointer keeps it until it is this far in…
    static let edgeExitFraction: CGFloat = 0.3
    /// …capped at 64 px.
    static let maxEdgeExit: CGFloat = 64
    /// Within this distance of the grid's own edge a drop wraps the
    /// layout…
    static let rootEnterMargin: CGFloat = 72
    /// …and stays a root drop until the pointer is this far in.
    static let rootExitMargin: CGFloat = 120

    /// The edge zone of `point` in a pane's `rect`, or nil for the interior,
    /// which takes no drop. `previous` is the zone this same pane gave last
    /// time: the pointer keeps it until it crosses the wider exit band
    /// (hysteresis). Otherwise the
    /// closest edge whose entry band holds the point wins; ties go left,
    /// right, top, bottom.
    static func zone(at point: CGPoint, in rect: CGRect, previous: DropZone? = nil) -> DropZone? {
        let dLeft = point.x - rect.minX
        let dRight = rect.maxX - point.x
        let dTop = point.y - rect.minY
        let dBottom = rect.maxY - point.y
        let enterX = min(rect.width * edgeEnterFraction, maxEdgeBand)
        let enterY = min(rect.height * edgeEnterFraction, maxEdgeBand)
        let exitX = min(rect.width * edgeExitFraction, maxEdgeExit)
        let exitY = min(rect.height * edgeExitFraction, maxEdgeExit)

        switch previous {
        case .left? where dLeft <= exitX: return .left
        case .right? where dRight <= exitX: return .right
        case .top? where dTop <= exitY: return .top
        case .bottom? where dBottom <= exitY: return .bottom
        default: break
        }

        let bands: [(DropZone, CGFloat, CGFloat)] = [
            (.left, dLeft, enterX),
            (.right, dRight, enterX),
            (.top, dTop, enterY),
            (.bottom, dBottom, enterY),
        ]
        var best: DropZone?
        var bestDistance = CGFloat.infinity
        for (zone, distance, band) in bands where distance <= band && distance < bestDistance {
            best = zone
            bestDistance = distance
        }
        return best
    }

    /// The grid edge `point` is near, or nil. Outside the grid there is none. A `previous` root zone holds
    /// until the pointer is `rootExitMargin` from that edge; otherwise the
    /// closest edge within `rootEnterMargin` wins, ties going left, right,
    /// top, bottom.
    static func rootZone(at point: CGPoint, gridSize: CGSize, previous: DropZone? = nil) -> DropZone? {
        let dLeft = point.x
        let dRight = gridSize.width - point.x
        let dTop = point.y
        let dBottom = gridSize.height - point.y
        guard dLeft >= 0, dRight >= 0, dTop >= 0, dBottom >= 0 else { return nil }
        if let previous {
            let distance = switch previous {
            case .left: dLeft
            case .right: dRight
            case .top: dTop
            case .bottom: dBottom
            }
            if distance <= rootExitMargin { return previous }
        }
        let closest = min(dLeft, dRight, dTop, dBottom)
        guard closest <= rootEnterMargin else { return nil }
        if dLeft == closest { return .left }
        if dRight == closest { return .right }
        if dTop == closest { return .top }
        return .bottom
    }

    /// What a drop at `point` would land on: a grid edge first, then an edge of the pane whose slot holds the point
    /// (half-open, so a shared edge has one owner). Nil over a pane's
    /// interior or over no candidate. `previous` is the last result, for the
    /// hysteresis of both: a root zone carries over to the root, a pane's
    /// zone only to the same pane (crossing to another pane starts fresh).
    static func target(
        at point: CGPoint,
        gridSize: CGSize,
        candidates: [DropCandidate],
        previous: DropTarget? = nil
    ) -> DropTarget? {
        let previousRoot = previous.flatMap { $0.pane == nil ? $0.zone : nil }
        if let edge = rootZone(at: point, gridSize: gridSize, previous: previousRoot) {
            return DropTarget(pane: nil, zone: edge)
        }
        for candidate in candidates where candidate.rect.width > 0 && candidate.rect.height > 0 {
            let rect = candidate.rect
            guard point.x >= rect.minX, point.x < rect.maxX, point.y >= rect.minY, point.y < rect.maxY
            else { continue }
            let previousZone = previous.flatMap { $0.pane == candidate.id ? $0.zone : nil }
            return zone(at: point, in: rect, previous: previousZone).map {
                DropTarget(pane: candidate.id, zone: $0)
            }
        }
        return nil
    }

    /// The root split, from the dividers whose split path is the root (`[]`).
    static func rootSplit(_ dividers: [GridDivider]) -> RootSplit? {
        let root = dividers.filter(\.path.isEmpty)
        guard let first = root.first else { return nil }
        return RootSplit(vertical: first.orientation == .vertical, children: root.count + 1)
    }

    /// Where something dropped on `target` lands when nothing is taken out
    /// of the layout first (a detached tab: its pane stays), in layout
    /// units: half of the target pane on that side (`splitAtLeaf`), and for
    /// a grid edge the share the layout gives a new root child
    /// (`splitAtRoot`: `1 / (n + 1)` when the root already splits that way,
    /// else half).
    static func landingRect(for target: DropTarget, paneRect: LayoutRect?, rootSplit: RootSplit?) -> LayoutRect? {
        let unit = GridGeometry.layoutUnit
        guard target.pane != nil else {
            let sideways = target.zone == .left || target.zone == .right
            let share: Double = if let rootSplit, rootSplit.vertical == sideways {
                1 / Double(rootSplit.children + 1)
            } else {
                0.5
            }
            return switch target.zone {
            case .left: LayoutRect(x: 0, y: 0, w: unit * share, h: unit)
            case .right: LayoutRect(x: unit * (1 - share), y: 0, w: unit * share, h: unit)
            case .top: LayoutRect(x: 0, y: 0, w: unit, h: unit * share)
            case .bottom: LayoutRect(x: 0, y: unit * (1 - share), w: unit, h: unit * share)
            }
        }
        guard let pane = paneRect else { return nil }
        return switch target.zone {
        case .left: LayoutRect(x: pane.x, y: pane.y, w: pane.w / 2, h: pane.h)
        case .right: LayoutRect(x: pane.x + pane.w / 2, y: pane.y, w: pane.w / 2, h: pane.h)
        case .top: LayoutRect(x: pane.x, y: pane.y, w: pane.w, h: pane.h / 2)
        case .bottom: LayoutRect(x: pane.x, y: pane.y + pane.h / 2, w: pane.w, h: pane.h / 2)
        }
    }
}

// MARK: - Dwell

/// When a drag's landing engages and lets go: a dwell gate for edge and
/// root-edge drops, plus two holds so a preview never flaps, as a value with
/// no timers. The caller feeds it the landing under
/// the pointer (`DropZones.target`) and the time, and calls `tick` when
/// `deadline` passes; it answers when a landing engages (the grid previews
/// it) and when the engaged one lets go.
///
/// - A landing held for `dwell` engages, whether or not the pointer moved
///   meanwhile. Sweeping across landings restarts the dwell, so only a
///   deliberate short hold reflows the grid.
/// - An engaged landing is shown for at least `minimumHold`: a preview
///   finishes its reflow before anything replaces it.
/// - Leaving it lets go only after `leaveGrace` off it (and the minimum
///   hold), so a pointer grazing a zone boundary does not un-snap and
///   re-snap. A new landing that engages meanwhile replaces it directly —
///   one reflow from one preview to the next, never back through the real
///   layout.
struct DragHover: Equatable {
    /// How long a landing must be held before it engages.
    static let dwell: TimeInterval = 0.14
    /// One `--pane-move`: the shortest a preview stays.
    static let minimumHold: TimeInterval = 0.24
    /// How long the pointer may be off an engaged landing before it lets go.
    static let leaveGrace: TimeInterval = 0.10
    /// Timers may fire a hair early on another clock.
    private static let slack: TimeInterval = 0.001

    enum Change: Equatable {
        /// A landing engaged (or replaced the engaged one): preview it.
        case engage(DropTarget)
        /// The engaged landing let go: preview nothing.
        case disengage
    }

    /// The landing under the pointer, classified with hysteresis.
    private(set) var hovered: DropTarget?
    /// When `hovered` became what it is.
    private(set) var since: TimeInterval = 0
    /// The landing being previewed; nil while none is.
    private(set) var engaged: DropTarget?
    /// When `engaged` engaged.
    private(set) var engagedAt: TimeInterval = 0

    init() {}

    /// The next time something can change with the pointer held still; nil
    /// when nothing is waiting.
    var deadline: TimeInterval? {
        guard hovered != engaged else { return nil }
        let hold = engaged == nil ? -TimeInterval.infinity : engagedAt + DragHover.minimumHold
        if hovered != nil {
            return max(since + DragHover.dwell, hold)
        }
        return max(since + DragHover.leaveGrace, hold)
    }

    /// The pointer moved to `point` at `time`. Nil `candidates`: nothing
    /// takes a drop.
    mutating func move(
        to point: CGPoint,
        at time: TimeInterval,
        gridSize: CGSize,
        candidates: [DropCandidate]?
    ) -> Change? {
        let target = candidates.flatMap {
            DropZones.target(at: point, gridSize: gridSize, candidates: $0, previous: hovered)
        }
        return hover(target, at: time)
    }

    /// `target` is under the pointer at `time`.
    mutating func hover(_ target: DropTarget?, at time: TimeInterval) -> Change? {
        if target != hovered {
            hovered = target
            since = time
        }
        return tick(at: time)
    }

    /// Time passed (the pointer may not have moved).
    mutating func tick(at time: TimeInterval) -> Change? {
        guard hovered != engaged else { return nil }
        if engaged != nil, time + DragHover.slack < engagedAt + DragHover.minimumHold { return nil }
        if let hovered {
            guard time - since >= DragHover.dwell - DragHover.slack else { return nil }
            engaged = hovered
            engagedAt = time
            return .engage(hovered)
        }
        guard engaged != nil, time - since >= DragHover.leaveGrace - DragHover.slack else { return nil }
        engaged = nil
        return .disengage
    }

    /// Nothing is under the pointer any more (the drag went back to a tab
    /// strip): an engaged landing lets go at once.
    mutating func reset(at time: TimeInterval = 0) -> Change? {
        hovered = nil
        since = time
        guard engaged != nil else { return nil }
        engaged = nil
        return .disengage
    }
}

// MARK: - Tab strip

/// How a tab strip lays its tabs out while a tab is dragged.
struct TabStripDrag: Equatable {
    /// The dragged tab when it belongs to this strip; it is not drawn.
    var dragged: String?
    /// The dragged tab keeps a slot (the gap where it would land) instead of
    /// its slot closing.
    var keepsDragged: Bool
    /// The slot left open: for this strip's own tab where it would land
    /// (nil: where it was); for a tab from another strip where it would be
    /// inserted (nil: nowhere).
    var gap: Int?

    /// This strip's own tab, dragged along the strip.
    static func reorder(_ tab: String, gap: Int?) -> TabStripDrag {
        TabStripDrag(dragged: tab, keepsDragged: true, gap: gap)
    }

    /// This strip's own tab, dragged away: its slot closes.
    static func away(_ tab: String) -> TabStripDrag {
        TabStripDrag(dragged: tab, keepsDragged: false, gap: nil)
    }

    /// A tab from another strip, to be inserted at `index`.
    static func insert(at index: Int) -> TabStripDrag {
        TabStripDrag(dragged: nil, keepsDragged: false, gap: index)
    }
}

enum TabDragLayout {
    /// The number of slots the strip lays out, the slot of each of `tabs`
    /// (nil: not drawn), and the open slot the strip's own dragged tab would
    /// land in (it sits there, invisible, so a flight back can aim at it).
    /// The other tabs keep their order and flow around the open slot.
    static func slots(tabs: [String], drag: TabStripDrag?) -> (count: Int, slots: [Int?], draggedSlot: Int?) {
        guard let drag else { return (tabs.count, tabs.indices.map { $0 }, nil) }
        let draggedIndex = drag.dragged.flatMap { tabs.firstIndex(of: $0) }
        let count: Int
        let gap: Int?
        if let draggedIndex {
            if drag.keepsDragged {
                count = tabs.count
                gap = min(max(drag.gap ?? draggedIndex, 0), max(0, count - 1))
            } else {
                count = tabs.count - 1
                gap = nil
            }
        } else if let insert = drag.gap {
            count = tabs.count + 1
            gap = min(max(insert, 0), tabs.count)
        } else {
            return (tabs.count, tabs.indices.map { $0 }, nil)
        }
        var slots: [Int?] = []
        var next = 0
        for index in tabs.indices {
            if index == draggedIndex {
                slots.append(nil)
                continue
            }
            if next == gap { next += 1 }
            slots.append(next)
            next += 1
        }
        return (count, slots, draggedIndex != nil && drag.keepsDragged ? gap : nil)
    }

    /// The slot a pointer at `x` drops into: how many slot centers lie left
    /// of it, so the tab lands where it is held. `slots` are the strip's slot
    /// frames when the dragged tab occupies one of them.
    static func insertionIndex(x: CGFloat, slots: [CGRect]) -> Int {
        guard !slots.isEmpty else { return 0 }
        let before = slots.filter { $0.midX < x }.count
        return min(before, slots.count - 1)
    }
}
