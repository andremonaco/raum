import AppKit
@testable import RaumTerm
import XCTest

/// Wave 3 on a grid without a window: a drag that settles on a landing asks
/// the web for a preview (`drag-hover`), snaps into the slot the preview
/// gives it, un-snaps when it leaves, and commits or cancels with
/// `drag-end`; snapshots during and after the drag are taken, ignored or
/// restored as contract 5 says; and the header's review button.
@MainActor
final class DragPreviewTests: XCTestCase {
    private var host: NSView!
    private var grid: GridView!
    private var events: [[String: Any]] = []
    /// `drag-active` events.
    private var looks: [[String: Any]] = []
    /// Every event's type, in order.
    private var log: [String] = []
    private let t0 = CACurrentMediaTime()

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

    private var types: [String] { events.compactMap { $0["type"] as? String } }

    // An 800 × 600 grid: "a" on the left, "b" (two tabs) over "c" on the right.
    private let aReal = LayoutRect(x: 0, y: 0, w: 5000, h: 10000)
    private let bReal = LayoutRect(x: 5000, y: 0, w: 5000, h: 5000)
    private let cReal = LayoutRect(x: 5000, y: 5000, w: 5000, h: 5000)
    // Frames in grid coordinates (bottom-left origin), gap 6.
    private let aFrame = CGRect(x: 3, y: 3, width: 394, height: 594)
    private let bFrame = CGRect(x: 403, y: 303, width: 394, height: 294)
    private let cFrame = CGRect(x: 403, y: 3, width: 394, height: 294)

    // "a" dropped on b's bottom edge: b, a, c stacked (`splitAtLeaf` extends
    // the column, b's half split in two).
    private let aLanding = LayoutRect(x: 0, y: 2500, w: 10000, h: 2500)
    private let bPreview = LayoutRect(x: 0, y: 0, w: 10000, h: 2500)
    private let cPreview = LayoutRect(x: 0, y: 5000, w: 10000, h: 5000)
    private let aLandingFrame = CGRect(x: 3, y: 303, width: 794, height: 144)
    private let bPreviewFrame = CGRect(x: 3, y: 453, width: 794, height: 144)
    private let cPreviewFrame = CGRect(x: 3, y: 3, width: 794, height: 294)

    private func snapshot(
        a: LayoutRect? = nil,
        b: LayoutRect? = nil,
        c: LayoutRect? = nil,
        bTabs: [String] = ["tb", "tc"],
        extra: [GridPane] = [],
        drag: GridDragPreview? = nil,
        reviewable: Bool = false
    ) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 100, width: 800, height: 600),
            gap: 6,
            animate: GridAnimation(durationMs: 160),
            panes: [
                GridPane(id: "a", rect: a ?? aReal, kind: "claude-code", activeTabId: "ta",
                         tabs: [GridTab(id: "ta", sessionId: "s-ta", label: "a")], draggable: true,
                         reviewable: reviewable),
                GridPane(id: "b", rect: b ?? bReal, kind: "claude-code", activeTabId: bTabs.first,
                         tabs: bTabs.map { GridTab(id: $0, sessionId: "s-\($0)", label: $0) }, draggable: true),
                GridPane(id: "c", rect: c ?? cReal, kind: "shell", activeTabId: "td",
                         tabs: [GridTab(id: "td", label: "zsh")], draggable: true),
            ] + extra,
            dividers: [
                GridDivider(id: "0/1", orientation: .vertical,
                            rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [], index: 0),
                GridDivider(id: "1:0/1", orientation: .horizontal,
                            rect: LayoutRect(x: 5000, y: 4970, w: 5000, h: 60), path: [1], index: 0),
            ],
            theme: GridThemeSpec(),
            dropTargets: true,
            drag: drag
        )
    }

    /// The preview the web sends for "a" on b's bottom edge.
    private var preview: GridSnapshot {
        snapshot(a: aLanding, b: bPreview, c: cPreview, drag: GridDragPreview(source: "a"))
    }

    /// Pick "a" up by its header and hold it on b's bottom edge past the dwell.
    private func dragAOntoBsBottomEdge() {
        grid.apply(snapshot())
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 600, y: 290), time: t0)
        grid.dwellElapsed(at: t0 + 0.2)
    }

    private func frame(_ id: String) -> CGRect? { grid.paneView(id)?.frame }

    // MARK: Snap, commit

    func testHoldingOnALandingAnnouncesItAndThePreviewSnapsThePaneIntoItsSlot() throws {
        grid.apply(snapshot())
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 600, y: 290), time: t0)
        XCTAssertEqual(grid.drag?.target, DropTarget(pane: "b", zone: .bottom))
        XCTAssertTrue(events.isEmpty)
        grid.dwellElapsed(at: t0 + 0.1)
        XCTAssertTrue(events.isEmpty, "the dwell is 140 ms")
        grid.dwellElapsed(at: t0 + 0.2)
        XCTAssertEqual(types, ["drag-hover"])
        XCTAssertEqual(events[0]["kind"] as? String, "pane")
        XCTAssertEqual(events[0]["source"] as? String, "a")
        XCTAssertEqual(events[0]["target"] as? String, "b")
        XCTAssertEqual(events[0]["zone"] as? String, "bottom")
        XCTAssertNil(events[0]["tab"])

        grid.apply(preview)
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertEqual(grid.drag?.snapped, true)
        XCTAssertEqual(a.frame, aLandingFrame, "at its final size, where the drop puts it")
        XCTAssertEqual(a.targetFrame, aLandingFrame)
        XCTAssertFalse(a.lifted)
        XCTAssertTrue(a.snapped)
        XCTAssertEqual(frame("b"), bPreviewFrame)
        XCTAssertEqual(frame("c"), cPreviewFrame)
        XCTAssertTrue(grid.dragExtras.isEmpty)
        XCTAssertNotEqual(grid.realSnapshot?.panes[0].rect, aLanding, "the real layout is kept")

        // Moving within the landing leaves it where it is.
        grid.pressMoved(to: CGPoint(x: 640, y: 280), time: t0 + 0.3)
        XCTAssertEqual(a.frame, aLandingFrame)
        XCTAssertEqual(types, ["drag-hover"])

        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: 640, y: 280), time: t0 + 0.4))
        XCTAssertEqual(types, ["drag-hover", "drag-end", "pane-drop"])
        XCTAssertEqual(events[1]["committed"] as? Bool, true)
        XCTAssertEqual(events[2]["source"] as? String, "a")
        XCTAssertEqual(events[2]["target"] as? String, "b")
        XCTAssertEqual(events[2]["zone"] as? String, "bottom")
        XCTAssertEqual(a.frame, aLandingFrame, "nothing moves")
        XCTAssertFalse(a.snapped)
        XCTAssertNotNil(grid.pendingDrop)

        // The answer: the same rects, for real.
        let residuals = a.motion.residuals
        grid.apply(snapshot(a: aLanding, b: bPreview, c: cPreview))
        XCTAssertNil(grid.pendingDrop)
        XCTAssertEqual(a.frame, aLandingFrame)
        XCTAssertEqual(a.motion.residuals, residuals, "no new motion")
        XCTAssertEqual(frame("b"), bPreviewFrame)
        XCTAssertEqual(frame("c"), cPreviewFrame)
    }

    /// The snapped look goes on before the card moves into its slot, and
    /// the lifted look before it glides back: their shadows and rings ride
    /// the card's motion instead of jumping to the end size at once.
    func testTheLookRidesTheCardIntoItsSlotAndBack() throws {
        dragAOntoBsBottomEdge()
        grid.apply(preview)
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertTrue(a.snapped)
        XCTAssertEqual(a.elevation, .snapped)
        XCTAssertTrue(a.shownLookRidesMotion, "the snapped look moves with the card")
        grid.pressMoved(to: CGPoint(x: 200, y: 140), time: t0 + 0.3)
        grid.dwellElapsed(at: t0 + 0.45)
        XCTAssertTrue(a.lifted)
        XCTAssertEqual(a.elevation, .lifted)
        XCTAssertTrue(a.shownLookRidesMotion, "the lifted look moves with the glide back")
    }

    func testAPreviewOfTheSlotItCameFromStillSnapsItThere() throws {
        // "a" held on the grid's left edge: the layout stays as it is.
        grid.apply(snapshot())
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 30, y: 300), time: t0)
        XCTAssertEqual(grid.drag?.target, DropTarget(pane: nil, zone: .left))
        grid.dwellElapsed(at: t0 + 0.2)
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertNotEqual(a.frame, aFrame, "under the pointer")
        grid.apply(snapshot(drag: GridDragPreview(source: "a")))
        XCTAssertEqual(a.frame, aFrame, "into its slot, though the slot did not change")
        XCTAssertTrue(a.snapped)
    }

    func testReSnappingIntoItsOwnSlotWhileGlidingBackStillSnaps() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 30, y: 300), time: t0)
        grid.dwellElapsed(at: t0 + 0.2)
        grid.apply(snapshot(drag: GridDragPreview(source: "a")))
        XCTAssertEqual(a.frame, aFrame)
        // Past the 120 pt root exit band: once the grace is over, lets go
        // and glides to the pointer…
        grid.pressMoved(to: CGPoint(x: 200, y: 300), time: t0 + 0.3)
        XCTAssertEqual(types, ["drag-hover"], "a graze does not let go")
        XCTAssertEqual(a.frame, aFrame)
        grid.dwellElapsed(at: t0 + 0.45)
        XCTAssertEqual(types, ["drag-hover", "drag-hover"])
        XCTAssertNotEqual(a.frame, aFrame)
        grid.apply(snapshot())
        // …and comes straight back.
        grid.pressMoved(to: CGPoint(x: 30, y: 300), time: t0 + 0.5)
        grid.dwellElapsed(at: t0 + 0.7)
        XCTAssertEqual(types, ["drag-hover", "drag-hover", "drag-hover"])
        grid.apply(snapshot(drag: GridDragPreview(source: "a")))
        XCTAssertEqual(a.frame, aFrame)
        XCTAssertTrue(a.snapped)
    }

    func testAHeldLandingIsAnnouncedAgainSoTheWebKeepsItsPreview() {
        dragAOntoBsBottomEdge()
        grid.apply(preview)
        grid.keepAlive(DropTarget(pane: "b", zone: .bottom))
        XCTAssertEqual(types, ["drag-hover", "drag-hover"])
        XCTAssertEqual(events[1]["target"] as? String, "b")
        XCTAssertEqual(events[1]["zone"] as? String, "bottom")
        XCTAssertEqual(grid.drag?.snapped, true, "nothing else changes")
        grid.apply(preview)
        XCTAssertEqual(frame("a"), aLandingFrame, "and its answer moves nothing")
        // Let go: no more repeats.
        grid.pressMoved(to: CGPoint(x: 200, y: 140), time: t0 + 0.3)
        grid.dwellElapsed(at: t0 + 0.45)
        grid.keepAlive(DropTarget(pane: "b", zone: .bottom))
        XCTAssertEqual(types, ["drag-hover", "drag-hover", "drag-hover"])
        XCTAssertTrue(events[2]["zone"] is NSNull)
    }

    func testAPreviewThatArrivesAfterACommittedReleaseIsTheFinalLayout() {
        dragAOntoBsBottomEdge()
        grid.pressEnded(at: CGPoint(x: 600, y: 290), time: t0 + 0.3)
        XCTAssertEqual(types, ["drag-hover", "drag-end", "pane-drop"])
        grid.apply(preview)
        XCTAssertNil(grid.pendingDrop)
        XCTAssertEqual(frame("a"), aLandingFrame)
        XCTAssertEqual(frame("b"), bPreviewFrame)
        // It is the real layout from now on: the next drag hit-tests against
        // it and goes back to it, and nothing restores the old one.
        XCTAssertNil(grid.snapshot?.drag)
        XCTAssertEqual(grid.realSnapshot?.panes.map(\.rect), [aLanding, bPreview, cPreview])
        XCTAssertEqual(grid.realSlot("a"), aLandingFrame)
        grid.restoreIfPreviewing()
        XCTAssertEqual(frame("a"), aLandingFrame)
        XCTAssertEqual(frame("b"), bPreviewFrame)
        XCTAssertEqual(frame("c"), cPreviewFrame)
    }

    // MARK: Un-snap, cancel

    func testLeavingTheLandingUnsnapsAndTheWebRestoresTheLayout() throws {
        dragAOntoBsBottomEdge()
        grid.apply(preview)
        let a = try XCTUnwrap(grid.paneView("a"))
        // b's bottom edge in the preview, but a's own slot in the real layout,
        // which is what the drag tests against: no landing.
        grid.pressMoved(to: CGPoint(x: 200, y: 140), time: t0 + 0.3)
        XCTAssertEqual(types, ["drag-hover"], "the preview holds through the grace")
        XCTAssertEqual(a.frame, aLandingFrame)
        grid.dwellElapsed(at: t0 + 0.45)
        XCTAssertEqual(types, ["drag-hover", "drag-hover"])
        XCTAssertTrue(events[1]["target"] is NSNull)
        XCTAssertTrue(events[1]["zone"] is NSNull)
        XCTAssertEqual(grid.drag?.snapped, false)
        XCTAssertFalse(a.snapped)
        XCTAssertTrue(a.lifted)
        // Back under the pointer, at its own size: +0 right, +121 down.
        XCTAssertEqual(a.frame, CGRect(x: 3, y: -118, width: 394, height: 594))
        XCTAssertTrue(grid.dragExtras.isEmpty, "no grip pills")

        grid.apply(snapshot())
        XCTAssertEqual(frame("b"), bFrame)
        XCTAssertEqual(frame("c"), cFrame)
        XCTAssertEqual(a.frame, CGRect(x: 3, y: -118, width: 394, height: 594), "still following")
        XCTAssertEqual(grid.slotCover?.isHidden, false)
        XCTAssertEqual(grid.slotCover?.frame, aFrame)

        grid.pressEnded(at: CGPoint(x: 200, y: 140), time: t0 + 0.5)
        XCTAssertEqual(types, ["drag-hover", "drag-hover", "drag-end"])
        XCTAssertEqual(events[2]["committed"] as? Bool, false)
        XCTAssertEqual(a.frame, aFrame, "back home")
    }

    func testEscapeWhileSnappedCancelsAndLatePreviewsAreIgnored() throws {
        dragAOntoBsBottomEdge()
        grid.apply(preview)
        grid.cancelDrag()
        XCTAssertEqual(types, ["drag-hover", "drag-end"])
        XCTAssertEqual(events[1]["committed"] as? Bool, false)
        XCTAssertEqual(frame("a"), aFrame)
        XCTAssertFalse(try XCTUnwrap(grid.paneView("a")).snapped)
        XCTAssertTrue(grid.pressEnded(at: CGPoint(x: 600, y: 290)), "the release is not a click")

        // A preview still in flight is drawn with the real geometry.
        grid.apply(preview)
        XCTAssertEqual(frame("a"), aFrame)
        XCTAssertEqual(frame("b"), bFrame)
        XCTAssertEqual(frame("c"), cFrame)
        XCTAssertNil(grid.snapshot?.drag)
        // The real layout ends that.
        grid.apply(snapshot())
        XCTAssertFalse(grid.ignoresPreviews)
    }

    func testAHoverWithoutAnAnswerDoesNotSnapAndTheReleaseCancels() throws {
        dragAOntoBsBottomEdge()
        XCTAssertEqual(types, ["drag-hover"])
        grid.hoverUnanswered(DropTarget(pane: "b", zone: .bottom))
        XCTAssertEqual(grid.drag?.refused, true)
        XCTAssertTrue(grid.dragExtras.isEmpty, "no grip pills")
        grid.pressEnded(at: CGPoint(x: 600, y: 290), time: t0 + 0.8)
        XCTAssertEqual(types, ["drag-hover", "drag-end"])
        XCTAssertEqual(events[1]["committed"] as? Bool, false)
        XCTAssertEqual(frame("a"), aFrame)
    }

    func testTheWebDroppingThePreviewUnsnapsTheDrag() throws {
        dragAOntoBsBottomEdge()
        grid.apply(preview)
        let a = try XCTUnwrap(grid.paneView("a"))
        grid.apply(snapshot())
        XCTAssertEqual(grid.drag?.snapped, false)
        XCTAssertTrue(a.lifted)
        // Under the pointer again: +400 right, +271 down.
        XCTAssertEqual(a.frame, CGRect(x: 403, y: -268, width: 394, height: 594))
        XCTAssertEqual(frame("b"), bFrame)
        grid.pressEnded(at: CGPoint(x: 600, y: 290), time: t0 + 0.5)
        XCTAssertEqual(types, ["drag-hover", "drag-end"], "a dropped preview does not commit")
    }

    func testAPreviewNobodyTakesBackIsRestoredByTheGrid() {
        dragAOntoBsBottomEdge()
        grid.apply(preview)
        grid.pressMoved(to: CGPoint(x: 200, y: 140), time: t0 + 0.3)
        grid.dwellElapsed(at: t0 + 0.45)
        XCTAssertEqual(frame("b"), bPreviewFrame, "waiting for the web")
        // No answer within the timeout.
        grid.restoreIfPreviewing()
        XCTAssertEqual(frame("b"), bFrame)
        XCTAssertEqual(frame("c"), cFrame)
        XCTAssertNil(grid.snapshot?.drag)
        XCTAssertTrue(grid.isDragging, "the drag goes on")
    }

    func testACommittedDropNobodyAnswersIsUndone() {
        dragAOntoBsBottomEdge()
        grid.apply(preview)
        grid.pressEnded(at: CGPoint(x: 600, y: 290), time: t0 + 0.3)
        grid.resolvePendingDrop(bySnapshot: false)
        XCTAssertNil(grid.pendingDrop)
        XCTAssertEqual(frame("a"), aFrame)
        XCTAssertEqual(frame("b"), bFrame)
        XCTAssertEqual(frame("c"), cFrame)
    }

    func testAPreviewWithoutADragIsDrawnWithTheRealGeometry() {
        grid.apply(snapshot())
        grid.apply(preview)
        XCTAssertEqual(frame("a"), aFrame)
        XCTAssertEqual(frame("b"), bFrame)
        XCTAssertEqual(frame("c"), cFrame)
    }

    func testAPreviewOfAnotherSourceDoesNotSnap() throws {
        dragAOntoBsBottomEdge()
        grid.apply(snapshot(a: aLanding, b: bPreview, c: cPreview, drag: GridDragPreview(source: "b")))
        XCTAssertEqual(grid.drag?.snapped, false)
        XCTAssertEqual(frame("b"), bFrame)
        XCTAssertTrue(try XCTUnwrap(grid.paneView("a")).lifted)
    }

    // MARK: Tab detach

    /// Pull tc out of b and hold it on a's right edge.
    private func dragTcOntoAsRightEdge() throws {
        grid.apply(snapshot())
        let tc = try XCTUnwrap(grid.paneView("b")?.headerView.tabView("tc"))
        let rect = grid.convert(tc.bounds, from: tc)
        let start = CGPoint(x: rect.midX, y: grid.bounds.height - rect.midY)
        grid.pressBegan(pane: "b", tab: "tc", at: start)
        grid.pressMoved(to: CGPoint(x: 390, y: 150), time: t0)
        XCTAssertEqual(grid.drag?.tabMode, .detach(DropTarget(pane: "a", zone: .right)))
        grid.dwellElapsed(at: t0 + 0.2)
    }

    private let landing = LayoutRect(x: 2500, y: 0, w: 2500, h: 10000)
    private let landingFrame = CGRect(x: 203, y: 3, width: 194, height: 594)

    func testADetachedTabPreviewsWithAStandInAtItsLanding() throws {
        try dragTcOntoAsRightEdge()
        XCTAssertEqual(types, ["drag-hover"])
        XCTAssertEqual(events[0]["kind"] as? String, "tab")
        XCTAssertEqual(events[0]["source"] as? String, "b")
        XCTAssertEqual(events[0]["tab"] as? String, "tc")
        XCTAssertEqual(events[0]["target"] as? String, "a")
        XCTAssertEqual(events[0]["zone"] as? String, "right")

        grid.apply(snapshot(
            a: LayoutRect(x: 0, y: 0, w: 2500, h: 10000), drag: GridDragPreview(source: "b", landing: landing)))
        let standIn = try XCTUnwrap(grid.landingView)
        XCTAssertEqual(standIn.frame, landingFrame)
        XCTAssertNotNil(standIn.headerView.tabView("tc"), "the tab sits in its header")
        XCTAssertTrue(standIn.snapped)
        XCTAssertNil(standIn.hitTest(CGPoint(x: 10, y: 10)), "it takes no clicks")
        XCTAssertEqual(grid.tabGhost?.alphaValue, 0)
        XCTAssertEqual(frame("a"), CGRect(x: 3, y: 3, width: 194, height: 594))

        grid.pressEnded(at: CGPoint(x: 390, y: 150), time: t0 + 0.3)
        XCTAssertEqual(types, ["drag-hover", "drag-end", "tab-detach"])
        XCTAssertEqual(events[1]["committed"] as? Bool, true)
        XCTAssertEqual(events[2]["target"] as? String, "a")
        XCTAssertEqual(events[2]["zone"] as? String, "right")

        // Its pane appears where the stand-in was, without fading in.
        grid.apply(snapshot(
            a: LayoutRect(x: 0, y: 0, w: 2500, h: 10000), bTabs: ["tb"],
            extra: [GridPane(id: "n", rect: landing, kind: "claude-code", activeTabId: "tc",
                             tabs: [GridTab(id: "tc", sessionId: "s-tc", label: "tc")])]))
        XCTAssertNil(grid.landingView)
        XCTAssertNil(grid.tabGhost)
        XCTAssertNil(grid.pendingDrop)
        let n = try XCTUnwrap(grid.paneView("n"))
        XCTAssertEqual(n.frame, landingFrame)
        XCTAssertEqual(n.alphaValue, 1)
    }

    func testWithoutALandingTheGridDerivesIt() throws {
        try dragTcOntoAsRightEdge()
        grid.apply(snapshot(a: LayoutRect(x: 0, y: 0, w: 2500, h: 10000), drag: GridDragPreview(source: "b")))
        XCTAssertEqual(grid.landingView?.frame, landingFrame, "half of a, on its right")
    }

    func testLeavingTheLandingRemovesTheStandIn() throws {
        try dragTcOntoAsRightEdge()
        grid.apply(snapshot(drag: GridDragPreview(source: "b", landing: landing)))
        XCTAssertNotNil(grid.landingView)
        grid.pressMoved(to: CGPoint(x: 200, y: 300), time: t0 + 0.3)
        grid.dwellElapsed(at: t0 + 0.45)
        XCTAssertEqual(types, ["drag-hover", "drag-hover"])
        XCTAssertTrue(events[1]["zone"] is NSNull)
        XCTAssertNil(grid.landingView)
        XCTAssertEqual(grid.tabGhost?.alphaValue, 1)
        grid.cancelDrag()
        XCTAssertEqual(types, ["drag-hover", "drag-hover", "drag-end"])
        XCTAssertEqual(events[2]["committed"] as? Bool, false)
    }

    func testATabReorderAfterAPreviewClosesThePreviewFirst() throws {
        try dragTcOntoAsRightEdge()
        let tb = try XCTUnwrap(grid.paneView("b")?.headerView.tabView("tb"))
        let rect = grid.convert(tb.bounds, from: tb)
        let point = CGPoint(x: rect.minX + 10, y: grid.bounds.height - rect.midY)
        grid.pressMoved(to: point, time: t0 + 0.3)
        XCTAssertEqual(grid.drag?.tabMode, .reorder(index: 0))
        grid.pressEnded(at: point, time: t0 + 0.4)
        XCTAssertEqual(types, ["drag-hover", "drag-hover", "drag-end", "tab-move"])
        XCTAssertEqual(events[2]["committed"] as? Bool, false)
    }

    // MARK: Review button

    func testAReviewablePaneHasAReviewButton() throws {
        grid.apply(snapshot(reviewable: true))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        let button = a.headerView.reviewButton
        XCTAssertFalse(button.isHidden)
        XCTAssertTrue(b.headerView.reviewButton.isHidden, "b is not reviewable")
        XCTAssertEqual(button.toolTip, "Review this session")
        XCTAssertEqual(button.glyph, .review)
        // In the right cluster, clear of the tabs.
        let tab = try XCTUnwrap(a.headerView.tabView("ta"))
        XCTAssertLessThan(tab.frame.maxX, button.frame.minX)
        XCTAssertEqual(button.frame.size, CGSize(width: 16, height: 16))
        XCTAssertGreaterThan(button.frame.minX, a.headerView.bounds.width / 2)

        button.onPress?()
        XCTAssertEqual(types, ["pane-review"])
        XCTAssertEqual(events[0]["pane"] as? String, "a")
        XCTAssertEqual(events[0]["tab"] as? String, "ta")

        grid.apply(snapshot())
        XCTAssertTrue(a.headerView.reviewButton.isHidden, "gone when no longer reviewable")
    }

    // MARK: Link button

    func testAReviewablePaneHasALinkButtonBesideReview() throws {
        grid.apply(snapshot(reviewable: true))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        let link = a.headerView.linkButton
        XCTAssertFalse(link.isHidden)
        XCTAssertTrue(b.headerView.linkButton.isHidden, "b is not reviewable")
        XCTAssertEqual(link.name, "Copy session reference")
        XCTAssertEqual(link.glyph, .link)
        XCTAssertEqual(link.frame.size, CGSize(width: 16, height: 16))
        XCTAssertEqual(link.frame.maxX + 4, a.headerView.reviewButton.frame.minX, "right before review")

        link.onPress?()
        XCTAssertEqual(types, ["pane-reference"])
        XCTAssertEqual(events[0]["pane"] as? String, "a")
        XCTAssertEqual(events[0]["tab"] as? String, "ta")

        grid.apply(snapshot())
        XCTAssertTrue(a.headerView.linkButton.isHidden, "gone when no longer reviewable")
    }

    func testHoveringTheLinkButtonShowsItsNameInTheGridsTip() throws {
        grid.apply(snapshot(reviewable: true))
        let link = try XCTUnwrap(grid.paneView("a")).headerView.linkButton
        func tip() -> ChromeTipView? {
            grid.subviews.compactMap { $0 as? ChromeTipView }.first { !$0.isHidden }
        }
        func crossing(_ type: NSEvent.EventType) throws -> NSEvent {
            try XCTUnwrap(NSEvent.enterExitEvent(
                with: type, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
                context: nil, eventNumber: 0, trackingNumber: 0, userData: nil
            ))
        }
        let press = try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
            context: nil, eventNumber: 0, clickCount: 1, pressure: 1
        ))
        func waitForTheHoverDelay() { RunLoop.main.run(until: Date().addingTimeInterval(ChromeTipView.delay + 0.15)) }
        XCTAssertNil(link.toolTip, "no system tooltip over the grid's own")

        // Passing over it shows nothing.
        link.mouseEntered(with: try crossing(.mouseEntered))
        link.mouseExited(with: try crossing(.mouseExited))
        waitForTheHoverDelay()
        XCTAssertNil(tip())

        // Resting on it shows its name under it, after the delay.
        link.mouseEntered(with: try crossing(.mouseEntered))
        XCTAssertNil(tip(), "not before the delay")
        waitForTheHoverDelay()
        let shown = try XCTUnwrap(tip())
        XCTAssertEqual(shown.text, "Copy session reference")
        XCTAssertNil(shown.icon)
        XCTAssertTrue(shown.anchor === link)
        link.mouseExited(with: try crossing(.mouseExited))
        XCTAssertNil(tip(), "gone with the pointer")

        // A press puts it away for the copy's own tip, which leaving the
        // button then leaves alone.
        link.mouseEntered(with: try crossing(.mouseEntered))
        waitForTheHoverDelay()
        XCTAssertNotNil(tip())
        link.mouseDown(with: press)
        XCTAssertNil(tip())
        grid.perform(session: "s-ta", action: "reference-copied")
        link.mouseExited(with: try crossing(.mouseExited))
        XCTAssertEqual(tip()?.text, "Session link")
        XCTAssertEqual(tip()?.icon, .clipboard)
    }

    func testACopiedReferenceFlashesATipUnderTheLinkButton() throws {
        let saved = HeaderView.copiedDuration
        HeaderView.copiedDuration = 0.05
        defer { HeaderView.copiedDuration = saved }
        grid.apply(snapshot(reviewable: true))
        let link = try XCTUnwrap(grid.paneView("a")).headerView.linkButton
        func tip() -> ChromeTipView? {
            grid.subviews.compactMap { $0 as? ChromeTipView }.first { !$0.isHidden }
        }

        // Another pane's session, or one no pane shows, flashes nothing.
        grid.perform(session: "s-tb", action: "reference-copied")
        grid.perform(session: "s-gone", action: "reference-copied")
        XCTAssertNil(tip())

        grid.perform(session: "s-ta", action: "reference-copied")
        let shown = try XCTUnwrap(tip())
        XCTAssertEqual(shown.text, "Session link")
        XCTAssertEqual(shown.icon, .clipboard)
        XCTAssertTrue(shown.anchor === link)
        let button = grid.convert(link.bounds, from: link)
        XCTAssertEqual(shown.frame.midX, button.midX, accuracy: 1, "centered on the button")
        XCTAssertFalse(shown.frame.intersects(button))
        XCTAssertEqual(link.glyph, .link, "the button itself stays as it is")
        XCTAssertEqual(types, [], "nothing goes back to the web")
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        XCTAssertNil(tip(), "gone after a moment")

        // The button going away ends it at once.
        HeaderView.copiedDuration = 10
        grid.perform(session: "s-ta", action: "reference-copied")
        XCTAssertNotNil(tip())
        grid.apply(snapshot())
        XCTAssertNil(tip())
        // A hidden button flashes nothing.
        grid.perform(session: "s-ta", action: "reference-copied")
        XCTAssertNil(tip())
    }
}
