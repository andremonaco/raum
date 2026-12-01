import AppKit
@testable import RaumTerm
import XCTest

/// The grid view applied to snapshots inside a plain host view: no window
/// (so no animation and no screen), and only web-body panes (so no Ghostty
/// terminal is created). Checks the diff, the geometry rule in AppKit
/// coordinates, pointer pass-through and event wiring.
@MainActor
final class GridViewTests: XCTestCase {
    private var host: NSView!
    private var grid: GridView!
    private var events: [[String: Any]] = []

    override func setUp() {
        super.setUp()
        host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        events = []
        grid = GridView(emit: { [unowned self] event in self.events.append(event.payload) })
        host.addSubview(grid)
    }

    override func tearDown() {
        grid.tearDown()
        grid = nil
        host = nil
        super.tearDown()
    }

    private func snapshot(maximized: String? = nil, focused: String? = nil, panes: [GridPane]? = nil) -> GridSnapshot {
        GridSnapshot(
            generation: 1,
            bounds: CSSRect(x: 0, y: 100, width: 800, height: 600),
            gap: 6,
            maximized: maximized,
            focused: focused,
            animate: GridAnimation(durationMs: 160),
            panes: panes ?? [
                GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "ta", tabs: [GridTab(id: "ta", label: "zsh")]),
                GridPane(id: "b", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "claude-code",
                         activeTabId: "tb", tabs: [GridTab(id: "tb", label: "agent"), GridTab(id: "tc")]),
            ],
            dividers: [
                GridDivider(id: "0/1", orientation: .vertical,
                            rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [0], index: 0),
            ],
            theme: GridThemeSpec()
        )
    }

    func testGridFrameFollowsBoundsInHostCoordinates() {
        grid.apply(snapshot())
        // 100 px from the top of an 800 px unflipped host, 600 tall.
        XCTAssertEqual(grid.frame, CGRect(x: 0, y: 100, width: 800, height: 600))
        XCTAssertFalse(grid.isHidden)
    }

    func testPaneFramesFollowTheGeometryRule() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        XCTAssertEqual(a.frame, CGRect(x: 3, y: 3, width: 394, height: 594))
        XCTAssertEqual(b.frame, CGRect(x: 403, y: 3, width: 394, height: 594))
        XCTAssertFalse(a.isHidden)
        XCTAssertEqual(a.alphaValue, 1)
        // Body: 1 px in from the sides and bottom, header height from the top.
        XCTAssertEqual(a.headerView.frame, CGRect(x: 0, y: 0, width: 392, height: 32))
        XCTAssertEqual(a.bodyView.frame, CGRect(x: 0, y: 32, width: 392, height: 560))
        let divider = try XCTUnwrap(grid.dividerView("0/1"))
        // 4970…5030 units of 800 pt = 397.6…402.4, snapped to 2x pixels.
        XCTAssertEqual(divider.frame, CGRect(x: 397.5, y: 0, width: 5, height: 600))
        XCTAssertFalse(divider.isHidden)
    }

    func testMaximizedPaneFillsTheGridAndHidesTheRest() throws {
        grid.apply(snapshot())
        grid.apply(snapshot(maximized: "b"))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        XCTAssertEqual(b.frame, CGRect(x: 0, y: 0, width: 800, height: 600))
        XCTAssertTrue(a.isHidden)
        XCTAssertTrue(try XCTUnwrap(grid.dividerView("0/1")).isHidden)
        // The maximized pane is in front.
        XCTAssertTrue(grid.subviews.last === b)

        grid.apply(snapshot())
        XCTAssertEqual(b.frame, CGRect(x: 403, y: 3, width: 394, height: 594))
        XCTAssertFalse(a.isHidden)
        XCTAssertEqual(a.alphaValue, 1)
        XCTAssertFalse(try XCTUnwrap(grid.dividerView("0/1")).isHidden)
    }

    func testHiddenPanesKeepTheirViewAndRemovedPanesGo() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        var hidden = snapshot()
        hidden.panes[0].visible = false
        grid.apply(hidden)
        XCTAssertTrue(grid.paneView("a") === a, "same view, state kept")
        XCTAssertTrue(a.isHidden)

        var removed = snapshot()
        removed.panes.removeFirst()
        grid.apply(removed)
        XCTAssertNil(grid.paneView("a"))
        XCTAssertNil(a.superview)
    }

    func testWebBodiesAndGuttersPassThePointerThrough() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        // Points in the grid's superview (host) coordinates.
        func hostPoint(inPane x: CGFloat, _ yFromTop: CGFloat) -> CGPoint {
            let local = CGPoint(x: x, y: yFromTop) // pane is flipped
            return grid.convert(a.convert(local, to: grid), to: host)
        }
        XCTAssertNil(grid.hitTest(hostPoint(inPane: 200, 300)), "web body")
        let header = grid.hitTest(hostPoint(inPane: 200, 16))
        XCTAssertNotNil(header)
        XCTAssertTrue(header?.isDescendant(of: a.headerView) ?? false, "header takes the pointer")
        // The gutter between the panes is the divider's; the outer gutter is the web's.
        XCTAssertNil(grid.hitTest(grid.convert(CGPoint(x: 1, y: 300), to: host)))
    }

    func testCutoutsLetTheWebTakeTheHeader() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        let inHeader = grid.convert(a.convert(CGPoint(x: 200, y: 16), to: grid), to: host)
        XCTAssertNotNil(grid.hitTest(inHeader))
        // A web menu over the top-left of the grid (CSS px from bounds' top-left).
        grid.setOverlays(holes: [CGRect(x: 0, y: 0, width: 400, height: 100)], veils: [])
        XCTAssertNil(grid.hitTest(inHeader))
    }

    func testHeaderActionsEmitContractEvents() throws {
        grid.apply(snapshot(focused: "b"))
        let b = try XCTUnwrap(grid.paneView("b"))
        let actions = b.headerView.actions
        actions.selectTab("tc")
        actions.closeTab("tc")
        actions.newTab()
        actions.minimize()
        actions.toggleMaximize()
        actions.close()
        XCTAssertEqual(events.compactMap { $0["type"] as? String }, [
            "tab-select", "tab-close", "tab-new", "pane-minimize", "pane-maximize-toggle", "pane-close",
        ])
        XCTAssertTrue(events.allSatisfy { $0["pane"] as? String == "b" })
        XCTAssertEqual(events[0]["tab"] as? String, "tc")
    }

    func testDividerDragAndResetEmitEvents() throws {
        grid.apply(snapshot())
        let divider = try XCTUnwrap(grid.dividerView("0/1"))
        divider.onMove(divider.model, 6000)
        divider.onReset(divider.model)
        XCTAssertEqual(events.map { $0["type"] as? String }, ["divider-move", "divider-reset"])
        XCTAssertEqual(events[0]["position"] as? Double, 6000)
        XCTAssertEqual(events[0]["path"] as? [Int], [0])
    }

    func testFocusedPaneDimsTheOthersHeaders() throws {
        grid.apply(snapshot(focused: "b"))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        XCTAssertEqual(b.headerView.alphaValue, 1)
        XCTAssertEqual(a.headerView.alphaValue, 0.62, accuracy: 1e-6)
        grid.apply(snapshot(focused: nil))
        XCTAssertEqual(a.headerView.alphaValue, 1, "no focused pane: nothing dims")
    }

    func testChromeFontResolves() {
        let font = GridFonts.font(family: "JetBrains Mono", size: 10)
        XCTAssertEqual(font.pointSize, 10)
        XCTAssertEqual(font.familyName, "JetBrains Mono", "bundled font registered")
        let fallback = GridFonts.font(family: "No Such Font Family", size: 11)
        XCTAssertEqual(fallback.pointSize, 11)
        XCTAssertTrue(fallback.isFixedPitch)
    }
}
