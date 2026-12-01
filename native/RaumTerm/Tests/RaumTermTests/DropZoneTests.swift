import CoreGraphics
@testable import RaumTerm
import XCTest

/// Pure drag-and-drop geometry: drop-zone hit-testing with the web's bands
/// and hysteresis, a detached tab's landing, the anchors, and the tab
/// strip's slots and insertion index.
final class DropZoneTests: XCTestCase {
    private let pane = CGRect(x: 100, y: 100, width: 400, height: 200)

    // MARK: Pane zones (`paneZone` in paneDnD.ts)

    // 400 × 200: the entry band is min(15 %, 32 px) = 32 px across and
    // 30 px down; the exit band min(30 %, 64 px) = 64 px across, 60 px down.

    func testTheInteriorIsNoLandingAndTheEdgeBandsAreThoseEdges() {
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 300, y: 200), in: pane), "no center zone")
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 110, y: 200), in: pane), .left)
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 490, y: 200), in: pane), .right)
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 300, y: 110), in: pane), .top)
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 300, y: 290), in: pane), .bottom)
    }

    func testEntryBandsAreFifteenPercentCappedAt32Points() {
        // Across: 15 % of 400 is 60, capped at 32 (the boundary is inside).
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 132, y: 200), in: pane), .left)
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 132.5, y: 200), in: pane))
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 468, y: 200), in: pane), .right)
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 467.5, y: 200), in: pane))
        // Down: 15 % of 200 is 30, under the cap.
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 300, y: 130), in: pane), .top)
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 300, y: 130.5), in: pane))
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 300, y: 270), in: pane), .bottom)
        // A small pane's bands stay a fraction of it: 15 % of 100 is 15.
        let small = CGRect(x: 0, y: 0, width: 100, height: 100)
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 15, y: 50), in: small), .left)
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 16, y: 50), in: small))
    }

    func testAnEdgeHoldsUntilThePointerCrossesTheWiderExitBand() {
        // Entered on the left: it holds up to 64 px in (30 % of 400 is 120).
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 164, y: 200), in: pane, previous: .left), .left)
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 164.5, y: 200), in: pane, previous: .left))
        // Down: 30 % of 200 is 60.
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 300, y: 160), in: pane, previous: .top), .top)
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 300, y: 160.5), in: pane, previous: .top))
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 300, y: 240), in: pane, previous: .bottom), .bottom)
        // Without a previous zone the same point is the interior.
        XCTAssertNil(DropZones.zone(at: CGPoint(x: 150, y: 200), in: pane))
        // Off the previous edge's exit band, fresh classification decides.
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 490, y: 200), in: pane, previous: .left), .right)
    }

    func testCornersGoToTheCloserEdge() {
        // 20 px from the left, 25 px from the top: left.
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 120, y: 125), in: pane), .left)
        // 30 px from the left, 10 px from the top: top.
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 130, y: 110), in: pane), .top)
        // Bottom-right corner, closer to the bottom.
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 470, y: 295), in: pane), .bottom)
        // An exact tie goes to the earlier edge (left before top).
        XCTAssertEqual(DropZones.zone(at: CGPoint(x: 110, y: 110), in: pane), .left)
    }

    // MARK: Root edges (`rootEdgeZone` in paneDnD.ts)

    func testRootEdgesWithin72PointsOfTheGrid() {
        let grid = CGSize(width: 1000, height: 600)
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 0, y: 300), gridSize: grid), .left)
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 72, y: 300), gridSize: grid), .left)
        XCTAssertNil(DropZones.rootZone(at: CGPoint(x: 72.5, y: 300), gridSize: grid))
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 950, y: 300), gridSize: grid), .right)
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 500, y: 10), gridSize: grid), .top)
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 500, y: 590), gridSize: grid), .bottom)
        // A corner picks the closer edge; a tie the earlier one.
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 5, y: 15), gridSize: grid), .left)
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 20, y: 590), gridSize: grid), .bottom)
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 10, y: 10), gridSize: grid), .left)
        // Outside the grid there is no root edge.
        XCTAssertNil(DropZones.rootZone(at: CGPoint(x: -1, y: 300), gridSize: grid))
        XCTAssertNil(DropZones.rootZone(at: CGPoint(x: 500, y: 601), gridSize: grid))
    }

    func testARootEdgeHoldsUntil120PointsIn() {
        let grid = CGSize(width: 1000, height: 600)
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 120, y: 300), gridSize: grid, previous: .left), .left)
        XCTAssertNil(DropZones.rootZone(at: CGPoint(x: 120.5, y: 300), gridSize: grid, previous: .left))
        XCTAssertEqual(DropZones.rootZone(at: CGPoint(x: 500, y: 480), gridSize: grid, previous: .bottom), .bottom)
        // Outside the grid even a held edge lets go.
        XCTAssertNil(DropZones.rootZone(at: CGPoint(x: -1, y: 300), gridSize: grid, previous: .left))
    }

    func testTargetPrefersTheRootEdgeThenThePaneUnderThePointer() {
        let grid = CGSize(width: 1000, height: 600)
        let candidates = [
            DropCandidate(id: "a", rect: CGRect(x: 0, y: 0, width: 500, height: 600)),
            DropCandidate(id: "b", rect: CGRect(x: 500, y: 0, width: 500, height: 600)),
        ]
        func target(_ x: CGFloat, _ y: CGFloat, _ previous: DropTarget? = nil) -> DropTarget? {
            DropZones.target(at: CGPoint(x: x, y: y), gridSize: grid, candidates: candidates, previous: previous)
        }
        XCTAssertEqual(target(10, 300), DropTarget(pane: nil, zone: .left))
        XCTAssertNil(target(250, 300), "a pane's interior is no landing")
        XCTAssertEqual(target(480, 300), DropTarget(pane: "a", zone: .right))
        // The shared edge belongs to the pane on its right (half-open slots).
        XCTAssertEqual(target(500, 300), DropTarget(pane: "b", zone: .left))
        // A root edge holds against the pane under it…
        XCTAssertEqual(target(100, 300, DropTarget(pane: nil, zone: .left)), DropTarget(pane: nil, zone: .left))
        // …and a pane's edge only for the same pane: crossing the seam starts fresh.
        XCTAssertEqual(target(440, 300, DropTarget(pane: "a", zone: .right)), DropTarget(pane: "a", zone: .right))
        XCTAssertNil(target(440, 300))
        XCTAssertEqual(target(510, 300, DropTarget(pane: "a", zone: .right)), DropTarget(pane: "b", zone: .left))
        // Over no candidate (the dragged pane's own slot): nothing.
        XCTAssertNil(DropZones.target(at: CGPoint(x: 480, y: 300), gridSize: grid, candidates: [candidates[1]]))
        XCTAssertNil(target(1200, 300))
        // An empty slot never matches.
        XCTAssertNil(DropZones.target(
            at: CGPoint(x: 250, y: 300), gridSize: grid,
            candidates: [DropCandidate(id: "z", rect: CGRect(x: 250, y: 300, width: 0, height: 0))]))
    }

    func testThereIsNoCenterZone() {
        XCTAssertEqual(DropZone.allCases, [.left, .right, .top, .bottom])
        XCTAssertNil(DropZone(rawValue: "center"))
    }

    // MARK: Landing of a detached tab

    func testALandingIsHalfTheTargetOnThatSide() throws {
        let right = LayoutRect(x: 5000, y: 0, w: 5000, h: 10000)
        XCTAssertEqual(
            DropZones.landingRect(for: DropTarget(pane: "b", zone: .left), paneRect: right, rootSplit: nil),
            LayoutRect(x: 5000, y: 0, w: 2500, h: 10000))
        XCTAssertEqual(
            DropZones.landingRect(for: DropTarget(pane: "b", zone: .right), paneRect: right, rootSplit: nil),
            LayoutRect(x: 7500, y: 0, w: 2500, h: 10000))
        XCTAssertEqual(
            DropZones.landingRect(for: DropTarget(pane: "b", zone: .bottom), paneRect: right, rootSplit: nil),
            LayoutRect(x: 5000, y: 5000, w: 5000, h: 5000))
        XCTAssertNil(DropZones.landingRect(for: DropTarget(pane: "b", zone: .left), paneRect: nil, rootSplit: nil))
    }

    func testARootLandingTakesTheShareANewRootChildGets() {
        // No split at the root: half of the grid.
        XCTAssertEqual(
            DropZones.landingRect(for: DropTarget(pane: nil, zone: .left), paneRect: nil, rootSplit: nil),
            LayoutRect(x: 0, y: 0, w: 5000, h: 10000))
        // Three columns side by side: a fourth gets a quarter.
        let columns = RootSplit(vertical: true, children: 3)
        XCTAssertEqual(
            DropZones.landingRect(for: DropTarget(pane: nil, zone: .right), paneRect: nil, rootSplit: columns),
            LayoutRect(x: 7500, y: 0, w: 2500, h: 10000))
        // Across the columns, the layout splits in two.
        XCTAssertEqual(
            DropZones.landingRect(for: DropTarget(pane: nil, zone: .top), paneRect: nil, rootSplit: columns),
            LayoutRect(x: 0, y: 0, w: 10000, h: 5000))
    }

    func testRootSplitIsReadFromTheRootDividers() {
        XCTAssertNil(DropZones.rootSplit([]))
        let nested = GridDivider(id: "n", orientation: .horizontal, rect: LayoutRect(x: 0, y: 0, w: 1, h: 1), path: [0])
        XCTAssertNil(DropZones.rootSplit([nested]), "only dividers of the root split count")
        let root = [
            GridDivider(id: "a", orientation: .vertical, rect: LayoutRect(x: 0, y: 0, w: 1, h: 1), path: [], index: 0),
            GridDivider(id: "b", orientation: .vertical, rect: LayoutRect(x: 0, y: 0, w: 1, h: 1), path: [], index: 1),
            nested,
        ]
        XCTAssertEqual(DropZones.rootSplit(root), RootSplit(vertical: true, children: 3))
    }

    // MARK: Anchors

    func testAnchorsSitOnEverySeamAndOuterEdge() {
        let grid = CGSize(width: 1000, height: 600)
        XCTAssertTrue(DropAnchors.compute(dividers: [], gridSize: grid).isEmpty, "a single pane has none")
        let divider = GridDivider(
            id: "d", orientation: .vertical, rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [])
        let anchors = DropAnchors.compute(dividers: [divider], gridSize: grid)
        XCTAssertEqual(anchors.count, 5)
        // The seam: a tall pill centered on the divider.
        XCTAssertEqual(anchors[0], DropAnchor(rect: CGRect(x: 494, y: 281, width: 12, height: 38), vertical: true))
        // Edge pills sit flush inside the grid.
        XCTAssertEqual(anchors[1].rect, CGRect(x: 0, y: 281, width: 12, height: 38))
        XCTAssertEqual(anchors[2].rect, CGRect(x: 988, y: 281, width: 12, height: 38))
        XCTAssertEqual(anchors[3], DropAnchor(rect: CGRect(x: 481, y: 0, width: 38, height: 12), vertical: false))
        XCTAssertEqual(anchors[4].rect, CGRect(x: 481, y: 588, width: 38, height: 12))
    }

    // MARK: Tab strip

    func testWithoutADragEveryTabHasItsOwnSlot() {
        let plan = TabDragLayout.slots(tabs: ["a", "b", "c"], drag: nil)
        XCTAssertEqual(plan.count, 3)
        XCTAssertEqual(plan.slots, [0, 1, 2])
    }

    func testReorderOpensTheGapWhereTheTabWouldLand() {
        let tabs = ["a", "b", "c", "d"]
        // Dragging "b": at rest the gap is where it was.
        var plan = TabDragLayout.slots(tabs: tabs, drag: .reorder("b", gap: nil))
        XCTAssertEqual(plan.count, 4)
        XCTAssertEqual(plan.slots, [0, nil, 2, 3])
        XCTAssertEqual(plan.draggedSlot, 1)
        // Held over the last slot: c and d slide left.
        plan = TabDragLayout.slots(tabs: tabs, drag: .reorder("b", gap: 3))
        XCTAssertEqual(plan.slots, [0, nil, 1, 2])
        XCTAssertEqual(plan.draggedSlot, 3)
        // Held over the first slot: a slides right.
        plan = TabDragLayout.slots(tabs: tabs, drag: .reorder("b", gap: 0))
        XCTAssertEqual(plan.slots, [1, nil, 2, 3])
        // Out of range clamps to the last slot.
        plan = TabDragLayout.slots(tabs: tabs, drag: .reorder("b", gap: 9))
        XCTAssertEqual(plan.slots, [0, nil, 1, 2])
    }

    func testATabDraggedAwayClosesItsSlot() {
        let plan = TabDragLayout.slots(tabs: ["a", "b", "c"], drag: .away("a"))
        XCTAssertEqual(plan.count, 2)
        XCTAssertEqual(plan.slots, [nil, 0, 1])
        XCTAssertNil(plan.draggedSlot)
    }

    func testATabFromAnotherStripOpensAnInsertionGap() {
        var plan = TabDragLayout.slots(tabs: ["x", "y"], drag: .insert(at: 1))
        XCTAssertEqual(plan.count, 3)
        XCTAssertEqual(plan.slots, [0, 2])
        plan = TabDragLayout.slots(tabs: ["x", "y"], drag: .insert(at: 2))
        XCTAssertEqual(plan.slots, [0, 1], "appended")
        plan = TabDragLayout.slots(tabs: ["x", "y"], drag: .insert(at: -3))
        XCTAssertEqual(plan.slots, [1, 2], "clamped to the front")
        // A drag that names a tab this strip does not have, without a gap,
        // changes nothing.
        plan = TabDragLayout.slots(tabs: ["x", "y"], drag: .away("q"))
        XCTAssertEqual(plan.count, 2)
        XCTAssertEqual(plan.slots, [0, 1])
    }

    func testInsertionIndexIsTheNumberOfSlotCentersLeftOfThePointer() {
        // Three 100 pt slots 10 pt apart: centers at 50, 160, 270.
        let slots = (0 ..< 3).map { CGRect(x: CGFloat($0) * 110, y: 0, width: 100, height: 22) }
        XCTAssertEqual(TabDragLayout.insertionIndex(x: -20, slots: slots), 0)
        XCTAssertEqual(TabDragLayout.insertionIndex(x: 49, slots: slots), 0)
        XCTAssertEqual(TabDragLayout.insertionIndex(x: 51, slots: slots), 1)
        XCTAssertEqual(TabDragLayout.insertionIndex(x: 160, slots: slots), 1, "on a center stays before it")
        XCTAssertEqual(TabDragLayout.insertionIndex(x: 200, slots: slots), 2)
        // Past the last center: the last slot (the strip has one slot per tab
        // when reordering, one more when inserting).
        XCTAssertEqual(TabDragLayout.insertionIndex(x: 999, slots: slots), 2)
        XCTAssertEqual(TabDragLayout.insertionIndex(x: 10, slots: []), 0)
    }
}
