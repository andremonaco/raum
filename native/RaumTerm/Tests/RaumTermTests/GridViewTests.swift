import AppKit
import GhosttyTerminal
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
        // Header: the 32 pt strip inside the 1 pt border. Body: `bodyInset`
        // (1, right inside the border) in from the sides and bottom, header
        // height from the top (relative to the clip, which is 1 pt in).
        XCTAssertEqual(a.headerView.frame, CGRect(x: 0, y: 0, width: 392, height: 32))
        XCTAssertEqual(a.bodyView.frame, CGRect(x: 0, y: 32, width: 392, height: 560))
        let leftEdge = try XCTUnwrap(grid.dividers[.init(divider: "0/1", pane: "a")])
        let rightEdge = try XCTUnwrap(grid.dividers[.init(divider: "0/1", pane: "b")])
        // Each from the middle of the gutter to 2 pt inside its pane.
        XCTAssertEqual(leftEdge.frame.minX, a.frame.maxX - 2)
        XCTAssertEqual(leftEdge.frame.maxX, 400)
        XCTAssertEqual(rightEdge.frame.minX, 400)
        XCTAssertEqual(rightEdge.frame.maxX, b.frame.minX + 2)
        // Not into the gutter around the grid.
        XCTAssertEqual(leftEdge.frame.minY, a.frame.minY)
        XCTAssertEqual(leftEdge.frame.maxY, a.frame.maxY)
        XCTAssertFalse(leftEdge.isHidden)
        XCTAssertFalse(rightEdge.isHidden)
        XCTAssertEqual(grid.dividers.values.filter { $0.isAccessibilityElement() }.count, 1)
    }

    func testMaximizedPaneFillsTheGridAndHidesTheRest() throws {
        grid.apply(snapshot())
        grid.apply(snapshot(maximized: "b"))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        // The whole grid, still a card inset by half the gap.
        XCTAssertEqual(b.frame, CGRect(x: 3, y: 3, width: 794, height: 594))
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

    func testARepeatedTabIdIsDrawnOnceAndSurvivesTheNextSnapshot() throws {
        // The header keys its tab views by id: a repeated id once trapped on
        // the second configure (any snapshot or chrome refresh after it).
        let json = """
        { "bounds": { "x": 0, "y": 100, "width": 800, "height": 600 },
          "panes": [{ "id": "a", "rect": { "x": 0, "y": 0, "w": 10000, "h": 10000 }, "activeTabId": "t",
                      "tabs": [{ "id": "t", "label": "one" }, { "id": "t", "label": "two" }, { "id": "u" }] }] }
        """
        let decoded = try XCTUnwrap(GridSnapshot.decode(json))
        grid.apply(decoded)
        grid.refreshChrome()
        grid.apply(decoded)
        let header = try XCTUnwrap(grid.paneView("a")?.headerView)
        XCTAssertNotNil(header.tabView("t"))
        XCTAssertNotNil(header.tabView("u"))
        XCTAssertEqual(header.slotFrames(count: decoded.panes[0].tabs.count).count, 2)
    }

    func testTearDownReleasesSessionsItNeverShowed() {
        gridSessions.setFactory { _ in InMemoryTerminalSession(write: { _ in }, resize: { _ in }) }
        defer { gridSessions.setFactory(nil) }
        // A native body on a pane with no room: the session is claimed (its
        // output buffers), but no terminal is made for it.
        let session = "teardown-unshown"
        grid.apply(snapshot(panes: [
            GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 0, h: 0), kind: "codex", activeTabId: "ta",
                     tabs: [GridTab(id: "ta", sessionId: session, nativeBody: true)]),
        ]))
        XCTAssertTrue(gridSessions.holds(session))
        XCTAssertNil(grid.terminal(for: session))
        grid.tearDown()
        XCTAssertFalse(gridSessions.holds(session))
    }

    func testWebBodiesAndTheOuterGutterPassThePointerThrough() throws {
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
        // The gutter between panes resizes them; the one around the grid
        // belongs to the web.
        XCTAssertTrue(grid.hitTest(grid.convert(CGPoint(x: 400, y: 300), to: host)) is GridDividerView)
        XCTAssertNil(grid.hitTest(grid.convert(CGPoint(x: 1, y: 300), to: host)))
        XCTAssertNil(grid.hitTest(grid.convert(CGPoint(x: 400, y: 1), to: host)))
        XCTAssertNil(grid.hitTest(grid.convert(CGPoint(x: 400, y: 599), to: host)))
    }

    func testNestedSplitsCanBeGrabbedAcrossTheirGuttersAndWhereTheyMeet() {
        var nested = snapshot()
        nested.dividers[0].rect.x += 0.4 // The pane rectangles are rounded to whole layout units.
        nested.panes[1].rect.h = 5000
        nested.panes.append(GridPane(
            id: "c", rect: LayoutRect(x: 5000, y: 5000, w: 5000, h: 5000), kind: "shell"))
        nested.dividers.append(GridDivider(
            id: "rows", orientation: .horizontal,
            rect: LayoutRect(x: 5000, y: 4970, w: 5000, h: 60), path: [1]))
        grid.apply(nested)

        func hit(_ x: CGFloat, _ y: CGFloat) -> GridDividerView? {
            grid.hitTest(grid.convert(CGPoint(x: x, y: y), to: host)) as? GridDividerView
        }
        for x: CGFloat in [396, 400, 404] {
            for y: CGFloat in [150, 450] {
                XCTAssertEqual(hit(x, y)?.moves.map(\.id), ["0/1"], "\(x), \(y)")
            }
        }
        for y: CGFloat in [296, 300, 304] {
            XCTAssertEqual(hit(600, y)?.moves.map(\.id), ["rows"], "\(y)")
        }
        XCTAssertNil(hit(393, 150), "inside the left pane")
        XCTAssertNil(hit(600, 307), "inside the lower pane")
        XCTAssertNil(hit(200, 300), "the row split ends at the left pane")
        // Where the two splits meet, one handle moves both.
        for (x, y) in [(400, 300), (396, 296), (404, 304), (396, 304)] as [(CGFloat, CGFloat)] {
            XCTAssertEqual(hit(x, y)?.moves.map(\.id).sorted(), ["0/1", "rows"], "\(x), \(y)")
        }
        XCTAssertEqual(grid.dividers.count, 6)
        grid.setDividersDimmed(true, animated: false)
        XCTAssertNil(hit(396, 150), "the resize handle steps aside during a pane drag")
        XCTAssertNil(hit(400, 300), "and so does the junction")
    }

    func testAJunctionDragMovesEverySplitThatMeetsThere() throws {
        var nested = snapshot()
        nested.panes[1].rect.h = 5000
        nested.panes.append(GridPane(
            id: "c", rect: LayoutRect(x: 5000, y: 5000, w: 5000, h: 5000), kind: "shell"))
        nested.dividers.append(GridDivider(
            id: "rows", orientation: .horizontal,
            rect: LayoutRect(x: 5000, y: 4970, w: 5000, h: 60), path: [1]))
        grid.apply(nested)
        func mouse(_ type: NSEvent.EventType, _ x: CGFloat, _ y: CGFloat, clicks: Int = 1) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(
                with: type, location: CGPoint(x: x, y: y), modifierFlags: [], timestamp: 0,
                windowNumber: 0, context: nil, eventNumber: 0, clickCount: clicks, pressure: 1))
        }
        let junction = try XCTUnwrap(
            grid.hitTest(grid.convert(CGPoint(x: 400, y: 300), to: host)) as? GridDividerView)
        XCTAssertTrue(junction.isJunction)
        XCTAssertFalse(junction.isAccessibilityElement())
        // 80 pt right and 60 pt down (window y grows up).
        junction.mouseDown(with: try mouse(.leftMouseDown, 400, 400))
        junction.mouseDragged(with: try mouse(.leftMouseDragged, 480, 340))
        junction.mouseUp(with: try mouse(.leftMouseUp, 480, 340))
        XCTAssertEqual(events.map { $0["type"] as? String }, ["divider-move", "divider-move"])
        let moved = Dictionary(uniqueKeysWithValues: events.map {
            (($0["path"] as? [Int]) ?? [-1], ($0["position"] as? Double) ?? -1)
        })
        XCTAssertEqual(moved[[0]] ?? 0, 6000, accuracy: 1e-6)
        XCTAssertEqual(moved[[1]] ?? 0, 6000, accuracy: 1e-6)
        events.removeAll()
        junction.mouseDown(with: try mouse(.leftMouseDown, 400, 400, clicks: 2))
        XCTAssertEqual(events.map { $0["type"] as? String }, ["divider-reset", "divider-reset"])
    }

    func testCutoutsLetTheWebTakeTheHeader() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        let inHeader = grid.convert(a.convert(CGPoint(x: 200, y: 16), to: grid), to: host)
        XCTAssertNotNil(grid.hitTest(inHeader))
        // A web menu over the top-left of the grid (CSS px from bounds' top-left).
        grid.setOverlays(holes: [WebHole(rect: CGRect(x: 0, y: 0, width: 400, height: 100))], veils: [])
        XCTAssertNil(grid.hitTest(inHeader))
    }

    func testRoundedCutoutsLeaveTheirCornersToTheGrid() throws {
        grid.apply(snapshot())
        let round = CornerRadii(topLeft: 12, topRight: 12, bottomRight: 12, bottomLeft: 12)
        // A rounded toast, 200 × 100 at (100, 100) CSS px from bounds' top-left.
        let toast = WebHole(rect: CGRect(x: 100, y: 100, width: 200, height: 100), radii: round)
        grid.setOverlays(holes: [toast], veils: [])
        // The grid's own coordinates: y up, 600 tall.
        func web(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: 600 - y) }
        XCTAssertTrue(grid.isUnderOverlay(web(200, 150)), "the middle")
        XCTAssertTrue(grid.isUnderOverlay(web(101, 150)), "an edge")
        XCTAssertFalse(grid.isUnderOverlay(web(101, 101)), "the top-left corner")
        XCTAssertFalse(grid.isUnderOverlay(web(299, 199)), "the bottom-right corner")
        let mask = try XCTUnwrap(grid.cutoutMaskPath)
        XCTAssertTrue(mask.contains(web(101, 101)), "the grid draws in the corner")
        XCTAssertFalse(mask.contains(web(200, 150)), "and not under the toast")
        XCTAssertTrue(mask.contains(web(50, 50)), "nor anywhere else it was")

        // Another overlay reaching into a corner paints there: cut out.
        let menu = WebHole(rect: CGRect(x: 60, y: 60, width: 60, height: 60))
        grid.setOverlays(holes: [toast, menu], veils: [])
        let covered = try XCTUnwrap(grid.cutoutMaskPath)
        XCTAssertFalse(covered.contains(web(101, 101)))
        XCTAssertTrue(covered.contains(web(299, 101)), "the other corners stay the grid's")
    }

    func testAnOverlayOpeningAndClosingFadesTheTerminalsOutOfItsPlaceAndBack() throws {
        grid.apply(snapshot())
        func web(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: 600 - y) }
        let chat = WebHole(rect: CGRect(x: 100, y: 100, width: 200, height: 100), id: 7)
        func fade() throws -> OverlayFade { try XCTUnwrap(grid.overlayFades.first { $0.id == 7 }) }

        // Opening: cut out, and the terminals fade out of it from full strength.
        grid.setOverlays(holes: [chat], veils: [])
        XCTAssertEqual(try fade().direction, .opening)
        XCTAssertEqual(try fade().layer.opacity, 0)
        let opening = try XCTUnwrap(fade().layer.animation(forKey: "overlay-fade") as? CABasicAnimation)
        XCTAssertEqual(opening.fromValue as? Float, 1)
        XCTAssertEqual(opening.duration, PaneMotion.overlayFade, accuracy: 1e-9)
        XCTAssertTrue(try XCTUnwrap(fade().layer.path).contains(web(200, 150)))
        XCTAssertFalse(try XCTUnwrap(grid.cutoutMaskPath).contains(web(200, 150)))
        XCTAssertTrue(grid.isUnderOverlay(web(200, 150)), "it takes clicks at once")

        // Moving while it opens: the fade follows it, and nothing new starts.
        let moved = WebHole(rect: CGRect(x: 120, y: 100, width: 200, height: 100), id: 7)
        grid.setOverlays(holes: [moved], veils: [])
        XCTAssertEqual(grid.overlayFades.count, 1)
        XCTAssertEqual(try fade().hole, moved)
        grid.settleOverlayFades(at: .infinity)
        XCTAssertTrue(grid.overlayFades.isEmpty)

        // Closing: the terminals come back over its place, which takes no
        // clicks any more; the place stays out of the full-strength mask until
        // the fade is over.
        grid.setOverlays(holes: [], veils: [])
        XCTAssertEqual(try fade().direction, .closing)
        XCTAssertEqual(try fade().layer.opacity, 1)
        let closing = try XCTUnwrap(fade().layer.animation(forKey: "overlay-fade") as? CABasicAnimation)
        XCTAssertEqual(closing.fromValue as? Float, 0)
        XCTAssertFalse(grid.isUnderOverlay(web(200, 150)))
        XCTAssertFalse(try XCTUnwrap(grid.cutoutMaskPath).contains(web(200, 150)))
        grid.settleOverlayFades(at: .infinity)
        XCTAssertNil(grid.layer?.mask, "nothing cut out: no mask")
    }

    func testAnOverlayThatTurnsAroundFadesFromWhereItIs() throws {
        grid.apply(snapshot())
        let chat = WebHole(rect: CGRect(x: 100, y: 100, width: 200, height: 100), id: 7)
        grid.setOverlays(holes: [chat], veils: [])
        let opening = try XCTUnwrap(grid.overlayFades.first)
        let halfway = opening.start + opening.timing.duration / 2
        let left = opening.value(at: halfway)
        XCTAssertGreaterThan(left, 0)
        XCTAssertLessThan(left, 1)
        // Closed right away: one fade, back toward the terminals.
        grid.setOverlays(holes: [], veils: [])
        XCTAssertEqual(grid.overlayFades.count, 1)
        let closing = try XCTUnwrap(grid.overlayFades.first)
        XCTAssertEqual(closing.direction, .closing)
        XCTAssertGreaterThan(closing.from, 0.9, "barely open: the terminals were still nearly all there")
    }

    func testOverlaysArriveAsNineNumbersPerHole() {
        let holes: [Double] = [
            10, 20, 300, 200, 12, 12, 8, 8, 42,
            0, 0, 50, 50, 0, 0, 0, 0, -1,
        ]
        let overlays = holes.withUnsafeBufferPointer {
            WebOverlays(holes: $0.baseAddress, holeCount: 2, veils: nil, veilCount: 0)
        }
        XCTAssertEqual(overlays.holes, [
            WebHole(
                rect: CGRect(x: 10, y: 20, width: 300, height: 200),
                radii: CornerRadii(topLeft: 12, topRight: 12, bottomRight: 8, bottomLeft: 8),
                id: 42
            ),
            // No usable id: cut in and out at once.
            WebHole(rect: CGRect(x: 0, y: 0, width: 50, height: 50)),
        ])
    }

    func testVeilsTintOnlyWhatTheGridPaints() throws {
        grid.apply(snapshot())
        XCTAssertNil(grid.tintMaskPath, "no veil, nothing to fit")
        // A dialog's backdrop over the whole grid. No pane here has a native
        // body: the web shows through them, already dimmed.
        let veil = WebVeil(rect: grid.bounds, color: CGColor(gray: 0, alpha: 0.4))
        grid.setOverlays(holes: [], veils: [veil])
        let region = try XCTUnwrap(grid.tintMaskPath)
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertFalse(a.hasNativeBody)
        let header = a.convert(CGPoint(x: 200, y: 16), to: grid)
        let body = a.convert(CGPoint(x: 200, y: a.bounds.midY + 20), to: grid)
        XCTAssertTrue(region.contains(header), "the header is the grid's")
        XCTAssertFalse(region.contains(body), "a web body is dimmed by the web alone")
        grid.setOverlays(holes: [], veils: [])
        XCTAssertNil(grid.tintMaskPath)
    }

    func testAFadingVeilLeavesWithItsBackdrop() throws {
        grid.apply(snapshot())
        // A backdrop the web fades: its tint stays, fading, once it is gone.
        let scrim = WebVeil(rect: grid.bounds, color: CGColor(gray: 0, alpha: 0.4), fades: true)
        grid.setOverlays(holes: [], veils: [scrim])
        grid.setOverlays(holes: [], veils: [])
        let leaving = try XCTUnwrap(grid.leavingVeils.first)
        XCTAssertEqual(leaving.opacity, 0)
        XCTAssertNotNil(leaving.animation(forKey: "veil-fade"))
        XCTAssertNotNil(grid.tintMaskPath, "still fitted to the panes while it fades")
        // Reopened meanwhile: the same tint turns around.
        grid.setOverlays(holes: [], veils: [scrim])
        XCTAssertTrue(grid.leavingVeils.isEmpty)
        XCTAssertEqual(leaving.opacity, 1)
        grid.setOverlays(holes: [], veils: [])
        grid.dropLeavingVeil(leaving)
        XCTAssertTrue(grid.leavingVeils.isEmpty)
        XCTAssertNil(leaving.superlayer)
        XCTAssertNil(grid.tintMaskPath)

        // One the web shows and hides at once does the same here.
        var plain = scrim
        plain.fades = false
        grid.setOverlays(holes: [], veils: [plain])
        grid.setOverlays(holes: [], veils: [])
        XCTAssertTrue(grid.leavingVeils.isEmpty)
        XCTAssertNil(grid.tintMaskPath)
    }

    func testOverlaysCutInAndOutAtOnceWithoutMotion() throws {
        var still = snapshot()
        still.theme.motion = GridMotionSpec()
        grid.apply(still)
        grid.setOverlays(holes: [WebHole(rect: CGRect(x: 100, y: 100, width: 200, height: 100), id: 7)], veils: [])
        XCTAssertTrue(grid.overlayFades.isEmpty)
        grid.setOverlays(holes: [], veils: [])
        XCTAssertTrue(grid.overlayFades.isEmpty)
        XCTAssertNil(grid.layer?.mask)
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
        func mouse(_ type: NSEvent.EventType, x: CGFloat, clicks: Int = 1) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(
                with: type, location: CGPoint(x: x, y: 400), modifierFlags: [], timestamp: 0,
                windowNumber: 0, context: nil, eventNumber: 0, clickCount: clicks, pressure: 1))
        }
        for x: CGFloat in [396, 404] {
            events.removeAll()
            let divider = try XCTUnwrap(grid.hitTest(CGPoint(x: x, y: 400)) as? GridDividerView)
            divider.mouseDown(with: try mouse(.leftMouseDown, x: x))
            divider.mouseDragged(with: try mouse(.leftMouseDragged, x: x + 80))
            divider.mouseUp(with: try mouse(.leftMouseUp, x: x + 80))
            divider.mouseDown(with: try mouse(.leftMouseDown, x: x, clicks: 2))
            XCTAssertEqual(events.map { $0["type"] as? String }, ["divider-move", "divider-reset"])
            XCTAssertEqual(events[0]["position"] as? Double, 6000)
            XCTAssertEqual(events[0]["path"] as? [Int], [0])
        }
    }

    func testFocusedPaneMakesTheOthersRecede() throws {
        grid.apply(snapshot(focused: "b"))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        XCTAssertEqual(b.dimVeilAlpha, 0)
        // 60 % opacity over the canvas is a 40 % canvas veil.
        XCTAssertEqual(a.dimVeilAlpha, 0.4, accuracy: 1e-6)
        XCTAssertTrue(a.dimmed)
        // Focus is elevation, not colour: the focused pane wears its shadow.
        XCTAssertEqual(b.elevation, .focused)
        XCTAssertEqual(a.elevation, .rest)
        XCTAssertEqual(b.headerView.controlsOpacity, 1, "controls at full strength when focused")
        XCTAssertEqual(a.headerView.controlsOpacity, 0.45, accuracy: 1e-6, "controls at rest")
        grid.apply(snapshot(focused: nil))
        XCTAssertEqual(a.dimVeilAlpha, 0, "no focused pane: nothing recedes")
        XCTAssertFalse(a.dimmed)
        XCTAssertEqual(b.elevation, .rest)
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
