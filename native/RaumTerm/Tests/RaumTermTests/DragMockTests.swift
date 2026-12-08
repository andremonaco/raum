import AppKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// The drag look: the dragged pane is a mock card (frame,
/// header, harness icon for a body) whose terminal keeps its size underneath
/// until the drop settles, and every other pane shrinks to 96.5 % while the
/// drag is on.
@MainActor
final class DragMockTests: XCTestCase {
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
        gridSessions.setFactory { _ in InMemoryTerminalSession(write: { _ in }, resize: { _ in }) }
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
        gridSessions.setFactory(nil)
        gridSessions.removeAll()
        super.tearDown()
    }

    private var types: [String] { events.compactMap { $0["type"] as? String } }

    /// "a" (a native terminal) beside "b" (two tabs, web bodies) on an
    /// 800 × 600 grid.
    private func snapshot(
        a: LayoutRect = LayoutRect(x: 0, y: 0, w: 5000, h: 10000),
        b: LayoutRect = LayoutRect(x: 5000, y: 0, w: 5000, h: 10000),
        drag: GridDragPreview? = nil
    ) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 100, width: 800, height: 600),
            gap: 6,
            animate: GridAnimation(durationMs: 160),
            panes: [
                GridPane(id: "a", rect: a, kind: "claude-code", activeTabId: "ta",
                         tabs: [GridTab(id: "ta", sessionId: "s-a", nativeBody: true)], draggable: true),
                GridPane(id: "b", rect: b, kind: "claude-code", activeTabId: "tb",
                         tabs: [GridTab(id: "tb", sessionId: "s-b"), GridTab(id: "tc", sessionId: "s-c")],
                         draggable: true),
            ],
            dividers: [
                GridDivider(id: "0/1", orientation: .vertical,
                            rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [], index: 0),
            ],
            dropTargets: true,
            drag: drag
        )
    }

    // "a" on the grid's bottom edge: b over a, each half the height.
    private let aLanding = LayoutRect(x: 0, y: 5000, w: 10000, h: 5000)
    private let bAbove = LayoutRect(x: 0, y: 0, w: 10000, h: 5000)
    /// a's body at rest (394 × 594 frame) and in its landing (794 × 294):
    /// 33 pt header on top, `bodyInset` 1 on the other sides.
    private let restBody = CGSize(width: 392, height: 560)
    private let landingBody = CGSize(width: 792, height: 260)

    private func terminalA() throws -> GridTerminal { try XCTUnwrap(grid.terminal(for: "s-a")) }

    /// Pick "a" up and hold it on the grid's bottom edge; the web previews it.
    private func snapAToTheBottom() throws {
        grid.apply(snapshot())
        XCTAssertEqual(try terminalA().view.frame.size, restBody)
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 400, y: 590), time: t0)
        XCTAssertEqual(grid.drag?.target, DropTarget(pane: nil, zone: .bottom))
        grid.dwellElapsed(at: t0 + 0.2)
        grid.apply(snapshot(a: aLanding, b: bAbove, drag: GridDragPreview(source: "a")))
        XCTAssertEqual(grid.drag?.snapped, true)
    }

    func testTheDraggedPaneIsAMockCardAndTheOthersShrink() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        XCTAssertFalse(a.mock)
        XCTAssertEqual(b.dragScale, 1)

        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 300, y: 300), time: t0)
        XCTAssertTrue(a.mock, "its body is the harness icon card")
        XCTAssertTrue(try terminalA().isMasked, "the terminal is covered, not torn down")
        XCTAssertEqual(grid.terminalSessionIds, ["s-a"])
        XCTAssertEqual(a.dragScale, 1.02, "lifted")
        XCTAssertTrue(b.shrunk)
        XCTAssertEqual(b.dragScale, 0.965, accuracy: 1e-9)

        grid.cancelDrag()
        XCTAssertFalse(a.mock)
        XCTAssertFalse(try terminalA().isMasked)
        XCTAssertFalse(b.shrunk, "the others grow back")
        XCTAssertEqual(a.dragScale, 1)
        XCTAssertEqual(b.dragScale, 1)
    }

    func testTheWebIsToldWhenTheDragLookTurnsOnAndOff() throws {
        try snapAToTheBottom()
        XCTAssertEqual(looks.count, 1, "on at the pick-up")
        XCTAssertEqual(looks[0]["active"] as? Bool, true)
        XCTAssertEqual(looks[0]["kind"] as? String, "pane")
        XCTAssertEqual(looks[0]["source"] as? String, "a")
        XCTAssertNil(looks[0]["tab"])
        grid.pressMoved(to: CGPoint(x: 400, y: 580), time: t0 + 0.3)
        XCTAssertEqual(looks.count, 1, "once per change")
        grid.pressEnded(at: CGPoint(x: 400, y: 580), time: t0 + 0.4)
        XCTAssertEqual(looks.count, 2)
        XCTAssertEqual(looks[1]["active"] as? Bool, false)
        XCTAssertEqual(looks[1]["source"] as? String, "a")
        XCTAssertEqual(log, ["drag-active", "drag-hover", "drag-active", "drag-end", "pane-drop"],
                       "off before the drag ends")
    }

    func testATabDragTellsTheLookEachTimeItLeavesAndRejoinsTheStrips() throws {
        grid.apply(snapshot())
        let b = try XCTUnwrap(grid.paneView("b"))
        let tc = try XCTUnwrap(b.headerView.tabView("tc"))
        let rect = grid.convert(tc.bounds, from: tc)
        let start = CGPoint(x: rect.midX, y: grid.bounds.height - rect.midY)
        grid.pressBegan(pane: "b", tab: "tc", at: start)
        grid.pressMoved(to: CGPoint(x: start.x + 8, y: start.y), time: t0)
        XCTAssertTrue(looks.isEmpty, "a reorder has no drag look")
        grid.pressMoved(to: CGPoint(x: 600, y: 300), time: t0)
        grid.pressMoved(to: CGPoint(x: start.x, y: start.y), time: t0 + 0.1)
        grid.pressMoved(to: CGPoint(x: 600, y: 300), time: t0 + 0.2)
        XCTAssertEqual(looks.map { $0["active"] as? Bool }, [true, false, true])
        XCTAssertEqual(looks[0]["kind"] as? String, "tab")
        XCTAssertEqual(looks[0]["source"] as? String, "b")
        XCTAssertEqual(looks[0]["tab"] as? String, "tc")
        grid.pressEnded(at: CGPoint(x: 600, y: 300), time: t0 + 0.3)
        XCTAssertEqual(looks.map { $0["active"] as? Bool }, [true, false, true, false])
        XCTAssertTrue(events.isEmpty, "never hovered a landing: no drag-end")
    }

    func testTheSnappedCardTakesItsLandingWithTheSameShrinkAsItsNeighbours() throws {
        try snapAToTheBottom()
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertEqual(a.frame, CGRect(x: 3, y: 3, width: 794, height: 294), "its landing's final size")
        XCTAssertTrue(a.mock)
        XCTAssertEqual(a.dragScale, 0.965, accuracy: 1e-9)
        XCTAssertEqual(grid.paneView("b")?.dragScale ?? 0, 0.965, accuracy: 1e-9)
        // The terminal underneath was not refitted for the preview.
        XCTAssertEqual(try terminalA().view.frame.size, restBody)
        XCTAssertTrue(try terminalA().isMasked)
    }

    func testACancelBringsTheTerminalBackAtItsSizeWithoutARefit() throws {
        try snapAToTheBottom()
        grid.cancelDrag()
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertFalse(a.mock)
        XCTAssertFalse(try terminalA().isMasked)
        XCTAssertEqual(a.frame, CGRect(x: 3, y: 3, width: 394, height: 594))
        XCTAssertEqual(try terminalA().view.frame.size, restBody)
        // The web's restore moves nothing of a's.
        grid.apply(snapshot())
        XCTAssertEqual(try terminalA().view.frame.size, restBody)
    }

    func testACommittedDropKeepsTheCardUntilItsAnswerThenFitsOnce() throws {
        try snapAToTheBottom()
        let a = try XCTUnwrap(grid.paneView("a"))
        grid.pressEnded(at: CGPoint(x: 400, y: 590), time: t0 + 0.3)
        XCTAssertEqual(types, ["drag-hover", "drag-end", "pane-drop"])
        XCTAssertTrue(a.mock, "still the card until the drop settles")
        XCTAssertFalse(try XCTUnwrap(grid.paneView("b")).shrunk, "the drag look ends at the release")
        XCTAssertEqual(a.dragScale, 1)
        XCTAssertEqual(try terminalA().view.frame.size, restBody)

        // The snap has landed by the time the answer comes.
        a.finishMotion()
        grid.apply(snapshot(a: aLanding, b: bAbove))
        XCTAssertNil(grid.pendingDrop)
        XCTAssertFalse(a.mock)
        XCTAssertFalse(try terminalA().isMasked)
        XCTAssertEqual(a.frame, CGRect(x: 3, y: 3, width: 794, height: 294), "nothing moved")
        XCTAssertEqual(try terminalA().view.frame.size, landingBody, "fitted to where it landed")
    }

    func testADropNobodyAnswersPutsTheTerminalBackAsItWas() throws {
        try snapAToTheBottom()
        grid.pressEnded(at: CGPoint(x: 400, y: 590), time: t0 + 0.3)
        grid.resolvePendingDrop(bySnapshot: false)
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertFalse(a.mock)
        XCTAssertEqual(a.frame, CGRect(x: 3, y: 3, width: 394, height: 594))
        XCTAssertEqual(try terminalA().view.frame.size, restBody)
    }

    func testATabShrinksThePanesOnlyOffTheStrips() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        let tc = try XCTUnwrap(b.headerView.tabView("tc"))
        let rect = grid.convert(tc.bounds, from: tc)
        let start = CGPoint(x: rect.midX, y: grid.bounds.height - rect.midY)
        grid.pressBegan(pane: "b", tab: "tc", at: start)
        // Along its strip: a reorder, no drag look.
        grid.pressMoved(to: CGPoint(x: start.x + 8, y: start.y), time: t0)
        XCTAssertEqual(grid.drag?.kind, .tab("tc"))
        XCTAssertFalse(a.shrunk)
        XCTAssertFalse(b.shrunk)
        // Off the strips: every pane shrinks, its own too.
        grid.pressMoved(to: CGPoint(x: 390, y: 300), time: t0)
        XCTAssertTrue(a.shrunk)
        XCTAssertTrue(b.shrunk)
        XCTAssertFalse(b.mock, "the pane stays; the tab is what moves")
        // Its stand-in is a mock card like a dragged pane.
        grid.dwellElapsed(at: t0 + 0.2)
        grid.apply(snapshot(
            a: LayoutRect(x: 0, y: 0, w: 2500, h: 10000),
            drag: GridDragPreview(source: "b", landing: LayoutRect(x: 2500, y: 0, w: 2500, h: 10000))))
        let standIn = try XCTUnwrap(grid.landingView)
        XCTAssertTrue(standIn.mock)
        XCTAssertEqual(standIn.dragScale, 0.965, accuracy: 1e-9)
        XCTAssertFalse(try terminalA().isMasked, "only a dragged pane is a card")
        // Back to its strip: the look ends.
        grid.pressMoved(to: CGPoint(x: start.x, y: start.y), time: t0 + 0.3)
        XCTAssertFalse(a.shrunk)
        XCTAssertFalse(b.shrunk)
        grid.cancelDrag()
    }

    func testTheShrinkStaysCenteredWhenAShrunkPaneIsResized() throws {
        grid.apply(snapshot())
        let b = try XCTUnwrap(grid.paneView("b"))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 300, y: 300), time: t0)
        let before = try XCTUnwrap(b.layer?.animation(forKey: "raum.transform") as? CAKeyframeAnimation)
        // A preview resizes b: its scale is re-centered for the new size.
        grid.pressMoved(to: CGPoint(x: 400, y: 590), time: t0 + 0.01)
        grid.dwellElapsed(at: t0 + 0.3)
        grid.apply(snapshot(a: aLanding, b: bAbove, drag: GridDragPreview(source: "a")))
        let after = try XCTUnwrap(b.layer?.animation(forKey: "raum.transform") as? CAKeyframeAnimation)
        XCTAssertFalse(before === after)
        let last = try XCTUnwrap((after.values?.last as? NSValue)?.caTransform3DValue)
        // scale(.965) about the center of 794 × 294: translation (1 − .965) · size / 2.
        XCTAssertEqual(last.m11, 0.965, accuracy: 1e-6)
        XCTAssertEqual(last.m41, 0.035 * 794 / 2, accuracy: 1e-3)
        XCTAssertEqual(last.m42, 0.035 * 294 / 2, accuracy: 1e-3)
        XCTAssertEqual(after.fillMode, .both, "held once it lands")
        XCTAssertFalse(after.isRemovedOnCompletion)
        grid.cancelDrag()
    }
}
