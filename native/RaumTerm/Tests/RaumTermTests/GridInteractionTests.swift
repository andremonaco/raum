import AppKit
@testable import RaumTerm
import XCTest

/// Wave 2 interactions on a grid without a window: drags are driven through
/// the same press / move / release entry points the header views call, in
/// grid points with a top-left origin. Web-body panes only (no terminals).
@MainActor
final class GridInteractionTests: XCTestCase {
    private var host: NSView!
    private var grid: GridView!
    private var events: [[String: Any]] = []
    /// `drag-active` events.
    private var looks: [[String: Any]] = []
    /// Every event's type, in order.
    private var log: [String] = []

    override func setUp() {
        super.setUp()
        host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        events = []
        looks = []
        log = []
        grid = GridView(emit: { [unowned self] event in
            self.log.append(event.payload["type"] as? String ?? "")
            // The drag look's on / off (`drag-active`) is checked on its own.
            if case .dragActive = event { self.looks.append(event.payload) } else { self.events.append(event.payload) }
        })
        host.addSubview(grid)
    }

    override func tearDown() {
        grid.tearDown()
        grid = nil
        host = nil
        super.tearDown()
    }

    /// Two panes side by side on an 800 × 600 grid: "a" with one tab, "b"
    /// with two.
    private func snapshot(
        draggable: Bool = true,
        dropTargets: Bool = true,
        maximized: String? = nil,
        aKind: String = "shell",
        a aRect: LayoutRect = LayoutRect(x: 0, y: 0, w: 5000, h: 10000),
        b bRect: LayoutRect = LayoutRect(x: 5000, y: 0, w: 5000, h: 10000),
        bTabs: [String] = ["tb", "tc"]
    ) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 100, width: 800, height: 600),
            gap: 6,
            maximized: maximized,
            animate: GridAnimation(durationMs: 160),
            panes: [
                GridPane(id: "a", rect: aRect, kind: aKind, activeTabId: "ta",
                         tabs: [GridTab(id: "ta", label: "zsh")], draggable: draggable),
                GridPane(id: "b", rect: bRect, kind: "claude-code", activeTabId: bTabs.first,
                         tabs: bTabs.map { GridTab(id: $0, sessionId: "s-\($0)", label: $0, renamable: true) },
                         draggable: draggable),
            ],
            dividers: [
                GridDivider(id: "0/1", orientation: .vertical,
                            rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [], index: 0),
            ],
            theme: GridThemeSpec(),
            dropTargets: dropTargets
        )
    }

    /// A view's frame in grid points, top-left origin.
    private func topLeft(_ view: NSView) -> CGRect {
        let frame = grid.convert(view.bounds, from: view)
        return CGRect(x: frame.minX, y: grid.bounds.height - frame.maxY, width: frame.width, height: frame.height)
    }

    private func tab(_ pane: String, _ id: String) throws -> CGRect {
        let view = try XCTUnwrap(grid.paneView(pane)?.headerView.tabView(id))
        return topLeft(view)
    }

    private var types: [String] { events.compactMap { $0["type"] as? String } }

    /// A clock for the dwell: drags are driven at explicit times.
    private let t0 = CACurrentMediaTime()

    // MARK: Pane drag

    func testPaneDragFollowsThePointerAndDropsOnAZone() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertEqual(a.frame, CGRect(x: 3, y: 3, width: 394, height: 594))

        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 202, y: 20), time: t0)
        XCTAssertFalse(grid.isDragging, "under the 4 pt threshold")

        // Into b's left edge band, clear of the grid's edges.
        grid.pressMoved(to: CGPoint(x: 410, y: 300), time: t0)
        XCTAssertTrue(grid.isDragging)
        XCTAssertEqual(grid.drag?.target, DropTarget(pane: "b", zone: .left))
        // The pane moved with the pointer: +210 right, +281 down (AppKit y up).
        XCTAssertEqual(a.frame.origin, CGPoint(x: 213, y: -278))
        XCTAssertTrue(a.lifted)
        XCTAssertTrue(grid.dragExtras.isEmpty, "no grip pills: the card simply floats")
        XCTAssertTrue(events.isEmpty, "nothing is announced before the dwell")

        // Held: the landing engages and is announced.
        grid.dwellElapsed(at: t0 + 0.15)
        XCTAssertEqual(types, ["drag-hover"])
        XCTAssertTrue(grid.dragExtras.isEmpty)

        // Released before the preview arrived: it still commits.
        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: 410, y: 300), time: t0 + 0.2))
        XCTAssertFalse(grid.isDragging)
        XCTAssertEqual(types, ["drag-hover", "drag-end", "pane-drop"])
        XCTAssertEqual(events[1]["committed"] as? Bool, true)
        XCTAssertEqual(events[2]["source"] as? String, "a")
        XCTAssertEqual(events[2]["target"] as? String, "b")
        XCTAssertEqual(events[2]["zone"] as? String, "left")
        // Left where it was dropped; the next snapshot settles it.
        XCTAssertEqual(a.frame.origin, CGPoint(x: 213, y: -278))
        XCTAssertFalse(a.lifted)
        XCTAssertNotNil(grid.pendingDrop)

        grid.apply(snapshot(
            a: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), b: LayoutRect(x: 0, y: 0, w: 5000, h: 10000)))
        XCTAssertNil(grid.pendingDrop)
        XCTAssertEqual(a.frame, CGRect(x: 403, y: 3, width: 394, height: 594))
        XCTAssertEqual(grid.paneView("b")?.frame, CGRect(x: 3, y: 3, width: 394, height: 594))
    }

    func testTheDraggedPaneStaysOnTopAndKeepsFollowingThroughASnapshot() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 600, y: 300))
        let dragged = a.frame
        // Something else changes meanwhile (b gets a third tab).
        grid.apply(snapshot(bTabs: ["tb", "tc", "td"]))
        XCTAssertTrue(grid.isDragging)
        XCTAssertEqual(a.frame, dragged, "not pulled back to its slot")
        let paneIndex = try XCTUnwrap(grid.subviews.firstIndex(of: a))
        let otherIndex = try XCTUnwrap(grid.subviews.firstIndex(of: grid.paneView("b")!))
        let dividerIndex = try XCTUnwrap(grid.subviews.firstIndex(of: grid.dividerView("0/1")!))
        XCTAssertGreaterThan(paneIndex, otherIndex)
        XCTAssertGreaterThan(paneIndex, dividerIndex)
        XCTAssertEqual(grid.dividerView("0/1")?.alphaValue, 0, "dividers step aside")
    }

    func testTheMiddleOfAPaneIsNoLandingEvenBetweenAgents() {
        grid.apply(snapshot(aKind: "codex"))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 600, y: 300), time: t0)
        XCTAssertNil(grid.drag?.target)
        grid.dwellElapsed(at: t0 + 1)
        XCTAssertTrue(events.isEmpty, "nothing to announce")
        grid.pressEnded(at: CGPoint(x: 600, y: 300), time: t0 + 1)
        XCTAssertEqual(types, ["drag-end"])
        XCTAssertEqual(events[0]["committed"] as? Bool, false)
    }

    func testReleasingOverNothingCancelsAndGoesBack() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        // Over its own (empty) slot: no target.
        grid.pressMoved(to: CGPoint(x: 200, y: 300))
        XCTAssertNil(grid.drag?.target)
        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: 200, y: 300)))
        XCTAssertEqual(types, ["drag-end"], "a pane drag always closes")
        XCTAssertEqual(events[0]["committed"] as? Bool, false)
        XCTAssertEqual(a.targetFrame, CGRect(x: 3, y: 3, width: 394, height: 594))
        XCTAssertEqual(a.frame, CGRect(x: 3, y: 3, width: 394, height: 594))
        XCTAssertFalse(a.lifted)
        XCTAssertNil(grid.pendingDrop)
    }

    func testEscapeCancelsAndTheReleaseIsNotAClick() throws {
        grid.apply(snapshot())
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 770, y: 300))
        grid.cancelDrag()
        XCTAssertFalse(grid.isDragging)
        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: 770, y: 300)), "swallowed")
        XCTAssertEqual(types, ["drag-end"])
        XCTAssertEqual(events[0]["committed"] as? Bool, false)
        XCTAssertEqual(grid.paneView("a")?.frame, CGRect(x: 3, y: 3, width: 394, height: 594))
        // The next press is an ordinary one again.
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        XCTAssertFalse(grid.pressEnded(at: CGPoint(x: 200, y: 19)))
    }

    func testTheGridEdgeIsARootTarget() throws {
        grid.apply(snapshot())
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 400, y: 300), time: t0)
        // 72 pt from the right edge wraps the layout (`ROOT_ENTER_MARGIN`).
        grid.pressMoved(to: CGPoint(x: 730, y: 300), time: t0)
        XCTAssertEqual(grid.drag?.target, DropTarget(pane: nil, zone: .right))
        grid.dwellElapsed(at: t0 + 0.2)
        XCTAssertEqual(types, ["drag-hover"])
        XCTAssertTrue(events[0]["target"] is NSNull)
        XCTAssertEqual(events[0]["zone"] as? String, "right")
        grid.pressEnded(at: CGPoint(x: 730, y: 300), time: t0 + 0.2)
        XCTAssertEqual(types, ["drag-hover", "drag-end", "pane-drop"])
        XCTAssertTrue(events[2]["target"] is NSNull)
        XCTAssertEqual(events[2]["zone"] as? String, "right")
    }

    func testOnlyDraggablePanesDragAndOnlyDropTargetsTakeDrops() throws {
        grid.apply(snapshot(draggable: false))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 770, y: 300))
        XCTAssertFalse(grid.isDragging)
        XCTAssertFalse(grid.pressEnded(at: CGPoint(x: 770, y: 300)), "an ordinary click")

        grid.apply(snapshot(dropTargets: false))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 770, y: 300))
        XCTAssertTrue(grid.isDragging, "it lifts")
        XCTAssertNil(grid.drag?.target, "but nothing takes it")
        XCTAssertTrue(grid.dragExtras.isEmpty)
        grid.pressEnded(at: CGPoint(x: 770, y: 300))
        XCTAssertEqual(types, ["drag-end"])
        XCTAssertEqual(events[0]["committed"] as? Bool, false)
    }

    func testAMaximizedPaneDoesNotDrag() {
        grid.apply(snapshot(maximized: "a"))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 500, y: 300))
        XCTAssertFalse(grid.isDragging)
    }

    func testATabOfAOneTabPaneDragsThePane() throws {
        grid.apply(snapshot())
        let ta = try tab("a", "ta")
        grid.pressBegan(pane: "a", tab: "ta", at: CGPoint(x: ta.midX, y: ta.midY))
        grid.pressMoved(to: CGPoint(x: ta.midX + 300, y: ta.midY + 200))
        XCTAssertEqual(grid.drag?.kind, .pane)
        grid.cancelDrag()
    }

    // MARK: Tab drag

    func testTabReordersWithinItsStrip() throws {
        grid.apply(snapshot())
        let b = try XCTUnwrap(grid.paneView("b"))
        let tb = try tab("b", "tb")
        let tc = try tab("b", "tc")
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        grid.pressMoved(to: CGPoint(x: tb.minX + 10, y: tc.midY + 6))
        XCTAssertEqual(grid.drag?.kind, .tab("tc"))
        XCTAssertEqual(grid.drag?.tabMode, .reorder(index: 0))
        XCTAssertEqual(b.headerView.stripDrag, .reorder("tc", gap: 0))
        // tb slid right into tc's old slot.
        XCTAssertEqual(try self.tab("b", "tb").minX, tc.minX, accuracy: 0.5)
        // The floating tab slides along the strip: its row does not move.
        let ghost = try XCTUnwrap(grid.tabGhost)
        XCTAssertEqual(topLeft(ghost).minY, tc.minY, accuracy: 0.5)

        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: tb.minX + 10, y: tc.midY)))
        XCTAssertEqual(types, ["tab-move"])
        XCTAssertEqual(events[0]["tab"] as? String, "tc")
        XCTAssertEqual(events[0]["fromPane"] as? String, "b")
        XCTAssertEqual(events[0]["toPane"] as? String, "b")
        XCTAssertEqual(events[0]["toIndex"] as? Int, 0)

        // The answering snapshot: the strips are plain again, the floating
        // tab flies into the tab's new slot.
        grid.apply(snapshot(bTabs: ["tc", "tb"]))
        XCTAssertNil(grid.tabGhost)
        XCTAssertNil(grid.pendingDrop)
        XCTAssertEqual(b.headerView.stripDrag, .reorder("tc", gap: nil), "its slot waits for the floating tab")
        XCTAssertEqual(try self.tab("b", "tc").minX, tb.minX, accuracy: 0.5)
    }

    func testAPaneDragPickedUpWhileATabLandsLeavesThatTabDrawn() throws {
        grid.apply(snapshot())
        let b = try XCTUnwrap(grid.paneView("b"))
        let tb = try tab("b", "tb")
        let tc = try tab("b", "tc")
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        grid.pressMoved(to: CGPoint(x: tb.minX + 10, y: tc.midY))
        grid.pressEnded(at: CGPoint(x: tb.minX + 10, y: tc.midY))
        grid.apply(snapshot(bTabs: ["tc", "tb"]))
        XCTAssertEqual(b.headerView.stripDrag, .reorder("tc", gap: nil))

        // Before the floating tab is in its slot, a pane is picked up.
        let ta = try tab("a", "ta")
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: ta.maxX + 40, y: ta.midY))
        grid.pressMoved(to: CGPoint(x: ta.maxX + 140, y: ta.midY + 200))
        XCTAssertEqual(grid.drag?.kind, .pane)
        RunLoop.main.run(until: Date().addingTimeInterval(GridView.settleDuration + 0.25))
        XCTAssertNil(b.headerView.stripDrag, "the landed tab's slot opens")
        XCTAssertEqual(try XCTUnwrap(b.headerView.tabView("tc")).alphaValue, 1)
        grid.cancelDrag()
    }

    func testATabLetGoWhereItWasIsNotAMove() throws {
        grid.apply(snapshot())
        let tc = try tab("b", "tc")
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        grid.pressMoved(to: CGPoint(x: tc.midX + 8, y: tc.midY))
        XCTAssertEqual(grid.drag?.tabMode, .reorder(index: 1))
        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: tc.midX + 8, y: tc.midY)))
        XCTAssertTrue(events.isEmpty)
        XCTAssertNil(grid.pendingDrop)
    }

    func testTabInsertsIntoAnotherPanesStrip() throws {
        grid.apply(snapshot(aKind: "claude-code"))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        let tc = try tab("b", "tc")
        let aHeader = topLeft(a.headerView)
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        // Over a's header, right of its only tab: appended.
        grid.pressMoved(to: CGPoint(x: aHeader.minX + 300, y: aHeader.midY))
        XCTAssertEqual(grid.drag?.tabMode, .insert(pane: "a", index: 1))
        XCTAssertEqual(a.headerView.stripDrag, .insert(at: 1))
        XCTAssertEqual(b.headerView.stripDrag, .away("tc"))
        // Before a's tab: inserted first.
        grid.pressMoved(to: CGPoint(x: aHeader.minX + 20, y: aHeader.midY))
        XCTAssertEqual(grid.drag?.tabMode, .insert(pane: "a", index: 0))
        grid.pressEnded(at: CGPoint(x: aHeader.minX + 20, y: aHeader.midY))
        XCTAssertEqual(types, ["tab-move"])
        XCTAssertEqual(events[0]["fromPane"] as? String, "b")
        XCTAssertEqual(events[0]["toPane"] as? String, "a")
        XCTAssertEqual(events[0]["toIndex"] as? Int, 0)
    }

    func testATabOnlyMovesIntoAPaneOfItsKind() throws {
        grid.apply(snapshot(aKind: "codex"))
        let a = try XCTUnwrap(grid.paneView("a"))
        let tc = try tab("b", "tc")
        let aHeader = topLeft(a.headerView)
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        // Over a codex pane's header: a detach, and that close to the top of
        // the grid it wraps the layout (`ROOT_ENTER_MARGIN`).
        grid.pressMoved(to: CGPoint(x: aHeader.minX + 300, y: aHeader.midY + 8))
        XCTAssertEqual(grid.drag?.tabMode, .detach(DropTarget(pane: nil, zone: .top)))
        XCTAssertNil(a.headerView.stripDrag)
        grid.cancelDrag()
    }

    func testTabDetachesOntoAPaneEdgeOrTheGridEdge() throws {
        grid.apply(snapshot(aKind: "codex"))
        let tc = try tab("b", "tc")
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        // Its own pane's middle: nowhere.
        grid.pressMoved(to: CGPoint(x: 600, y: 300), time: t0)
        XCTAssertNil(grid.drag?.tabMode)
        XCTAssertEqual(grid.paneView("b")?.headerView.stripDrag, .away("tc"))
        XCTAssertTrue(grid.dragExtras.isEmpty, "off the strips the tab simply floats")
        // Its own pane's left edge: split it.
        grid.pressMoved(to: CGPoint(x: 410, y: 300), time: t0)
        XCTAssertEqual(grid.drag?.tabMode, .detach(DropTarget(pane: "b", zone: .left)))
        // The other pane's right edge, held.
        grid.pressMoved(to: CGPoint(x: 390, y: 300), time: t0 + 0.1)
        XCTAssertEqual(grid.drag?.tabMode, .detach(DropTarget(pane: "a", zone: .right)))
        grid.dwellElapsed(at: t0 + 0.3)
        XCTAssertEqual(types, ["drag-hover"])
        XCTAssertEqual(events[0]["kind"] as? String, "tab")
        XCTAssertEqual(events[0]["source"] as? String, "b")
        XCTAssertEqual(events[0]["tab"] as? String, "tc")
        XCTAssertEqual(events[0]["target"] as? String, "a")
        XCTAssertEqual(events[0]["zone"] as? String, "right")
        grid.pressEnded(at: CGPoint(x: 390, y: 300), time: t0 + 0.3)
        XCTAssertEqual(types, ["drag-hover", "drag-end", "tab-detach"])
        XCTAssertEqual(events[1]["committed"] as? Bool, true)
        XCTAssertEqual(events[2]["tab"] as? String, "tc")
        XCTAssertEqual(events[2]["fromPane"] as? String, "b")
        XCTAssertEqual(events[2]["target"] as? String, "a")
        XCTAssertEqual(events[2]["zone"] as? String, "right")

        events = []
        grid.resolvePendingDrop(bySnapshot: false)
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        grid.pressMoved(to: CGPoint(x: 400, y: 590), time: t0 + 1)
        grid.pressEnded(at: CGPoint(x: 400, y: 590), time: t0 + 1.2)
        XCTAssertEqual(types, ["drag-end", "tab-detach"], "held past the dwell by the release itself")
        XCTAssertTrue(events[1]["target"] is NSNull)
        XCTAssertEqual(events[1]["zone"] as? String, "bottom")
    }

    func testATabLetGoBeforeTheDwellGoesHome() throws {
        grid.apply(snapshot(aKind: "codex"))
        let tc = try tab("b", "tc")
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        grid.pressMoved(to: CGPoint(x: 390, y: 300), time: t0)
        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: 390, y: 300), time: t0 + 0.05))
        XCTAssertTrue(events.isEmpty, "never announced, so no drag-end either")
        XCTAssertNil(grid.pendingDrop)
    }

    func testCancellingATabDragPutsTheStripBack() throws {
        grid.apply(snapshot())
        let b = try XCTUnwrap(grid.paneView("b"))
        let tc = try tab("b", "tc")
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        grid.pressMoved(to: CGPoint(x: 200, y: 300))
        grid.cancelDrag()
        XCTAssertTrue(events.isEmpty)
        XCTAssertNil(grid.tabGhost)
        XCTAssertEqual(b.headerView.stripDrag, .reorder("tc", gap: nil), "home slot kept for the flight back")
        XCTAssertEqual(try self.tab("b", "tc").minX, tc.minX, accuracy: 0.5)
    }

    func testWithoutDropTargetsATabOnlyReorders() throws {
        grid.apply(snapshot(dropTargets: false))
        let tc = try tab("b", "tc")
        grid.pressBegan(pane: "b", tab: "tc", at: CGPoint(x: tc.midX, y: tc.midY))
        grid.pressMoved(to: CGPoint(x: 200, y: 300))
        XCTAssertNil(grid.drag?.tabMode)
        grid.pressMoved(to: CGPoint(x: 100, y: 19))
        XCTAssertNil(grid.drag?.tabMode, "no other pane's strip either")
        grid.pressEnded(at: CGPoint(x: 100, y: 19))
        XCTAssertTrue(events.isEmpty)
    }

    // MARK: Rename, highlight

    func testRenameCommitsAsATabRenameEvent() throws {
        grid.apply(snapshot())
        let b = try XCTUnwrap(grid.paneView("b"))
        b.headerView.actions.renameTab("tc", "Build")
        b.headerView.actions.renameTab("tb", "")
        XCTAssertEqual(types, ["tab-rename", "tab-rename"])
        XCTAssertEqual(events[0]["pane"] as? String, "b")
        XCTAssertEqual(events[0]["tab"] as? String, "tc")
        XCTAssertEqual(events[0]["label"] as? String, "Build")
        XCTAssertEqual(events[1]["label"] as? String, "")
    }

    func testTooltipsComeFromTheSnapshot() throws {
        var snap = snapshot()
        snap.panes[1].tabs[0].tooltip = "Working status check\nlast prompt"
        grid.apply(snap)
        let b = try XCTUnwrap(grid.paneView("b"))
        XCTAssertEqual(b.headerView.tabView("tb")?.toolTip, "Working status check\nlast prompt")
        XCTAssertNil(b.headerView.tabView("tc")?.toolTip)
    }

    func testAFileDropTargetIsRaisedAboveTheOtherPanes() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        XCTAssertLessThan(grid.subviews.firstIndex(of: a)!, grid.subviews.firstIndex(of: b)!)
        a.setFileDragHover(true)
        grid.restackNow()
        XCTAssertGreaterThan(grid.subviews.firstIndex(of: a)!, grid.subviews.firstIndex(of: b)!)
        a.setFileDragHover(false)
        grid.restackNow()
        XCTAssertLessThan(grid.subviews.firstIndex(of: a)!, grid.subviews.firstIndex(of: b)!)
    }
}
