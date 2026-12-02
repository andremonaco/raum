import AppKit
@testable import RaumTerm
import XCTest

/// A pane's edge: one box-shadow look at a time (`PaneElevation`); rings concentric with the pane's rounded frame;
/// and nothing accent-coloured left at a pane's edge or corners once a drag
/// is over.
@MainActor
final class PaneLookTests: XCTestCase {
    private let palette = GridPalette(GridThemeSpec())

    // MARK: Pure

    func testEveryRingIsConcentricWithThePaneAndNeverCrossesItsEdge() {
        let radius: CGFloat = 12
        for size in [CGSize(width: 394, height: 594), CGSize(width: 60, height: 40)] {
            let pane = CGRect(origin: .zero, size: size)
            for elevation in PaneElevation.allCases {
                for ring in PaneLook.of(elevation, palette: palette).rings {
                    let frame = RingGeometry.frame(ring, paneSize: size)
                    let ringRadius = RingGeometry.radius(ring, paneRadius: radius)
                    // Concentric: the radius differs from the pane's by exactly
                    // the inset, so the ring runs parallel to the corner curve.
                    XCTAssertEqual(ringRadius, radius - ring.inset, "\(elevation)")
                    XCTAssertEqual(frame, pane.insetBy(dx: ring.inset, dy: ring.inset), "\(elevation)")
                    // Entirely inside the frame, or entirely outside it: a ring
                    // never straddles the edge, where a corner would show it.
                    XCTAssertTrue(ring.inset >= 0 || ring.inset + ring.width <= 0, "\(elevation) \(ring)")
                    if ring.inset >= 0 {
                        XCTAssertTrue(pane.contains(frame), "\(elevation)")
                        XCTAssertLessThanOrEqual(ringRadius, radius)
                    }
                }
            }
        }
    }

    func testTheWebsRulesDecideWhichLookWins() {
        func resolve(
            focused: Bool = false, unread: Bool = false, fileDrop: Bool = false, shrunk: Bool = false,
            lifted: Bool = false, snapped: Bool = false, zooming: Bool = false
        ) -> PaneElevation {
            PaneElevation.resolve(
                focused: focused, unread: unread, fileDrop: fileDrop, shrunk: shrunk,
                lifted: lifted, snapped: snapped, zooming: zooming)
        }
        XCTAssertEqual(resolve(), .rest)
        XCTAssertEqual(resolve(focused: true), .focused)
        XCTAssertEqual(resolve(focused: true, unread: true), .unread, "the unread look wins over focus")
        XCTAssertEqual(resolve(unread: true, fileDrop: true), .fileDrop)
        XCTAssertEqual(resolve(focused: true, zooming: true), .zoom, "(0,4,0)")
        XCTAssertEqual(resolve(focused: true, unread: true, shrunk: true), .shrunk, "(0,5,0)")
        XCTAssertEqual(resolve(focused: true, lifted: true), .lifted)
        XCTAssertEqual(resolve(lifted: true, snapped: true), .snapped, "(0,3,0)")
    }

    func testNoRestingLookIsAccentColoured() {
        let accent = palette.accent
        func isAccent(_ color: RGBA) -> Bool {
            abs(color.r - accent.r) < 1e-6 && abs(color.g - accent.g) < 1e-6 && abs(color.b - accent.b) < 1e-6
        }
        for elevation in PaneElevation.allCases where elevation.isResting {
            XCTAssertFalse(PaneLook.of(elevation, palette: palette).colors.contains(where: isAccent), "\(elevation)")
        }
        // Only the card under the pointer wears the accent.
        XCTAssertTrue(PaneLook.of(.lifted, palette: palette).colors.contains(where: isAccent))
    }

    func testTheLooksAreTheWebs() {
        XCTAssertEqual(PaneLook.of(.rest, palette: palette).shadows, palette.paneShadow)
        XCTAssertEqual(PaneLook.of(.focused, palette: palette).shadows, palette.paneShadowFocused)
        XCTAssertEqual(PaneLook.of(.zoom, palette: palette).shadows, palette.paneShadowLift)
        XCTAssertTrue(PaneLook.of(.rest, palette: palette).rings.isEmpty, "a hairline edge, no ring")
        XCTAssertTrue(PaneLook.of(.focused, palette: palette).rings.isEmpty, "focus is elevation, no ring")
        let unread = PaneLook.of(.unread, palette: palette)
        XCTAssertEqual(unread.rings.map(\.inset), [1, -1])
        XCTAssertEqual(unread.rings.map(\.width), [2, 1])
        XCTAssertNotNil(unread.pulse)
    }

    // MARK: On the grid

    private var host: NSView!
    private var grid: GridView!

    override func setUp() {
        super.setUp()
        host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        grid = GridView(emit: { _ in })
        host.addSubview(grid)
    }

    override func tearDown() {
        grid.tearDown()
        grid = nil
        host = nil
        super.tearDown()
    }

    private func snapshot(focused: String? = nil, unreadA: Bool = false) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 100, width: 800, height: 600),
            gap: 6,
            focused: focused,
            animate: GridAnimation(durationMs: 240),
            panes: [
                GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "codex", activeTabId: "ta",
                         tabs: [GridTab(id: "ta", sessionId: "s-a", state: unreadA ? "completed" : "idle", unread: unreadA)],
                         draggable: true),
                GridPane(id: "b", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "claude-code",
                         activeTabId: "tb", tabs: [GridTab(id: "tb", sessionId: "s-b")], draggable: true),
            ],
            dividers: [
                GridDivider(id: "0/1", orientation: .vertical,
                            rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [], index: 0),
            ],
            dropTargets: true
        )
    }

    /// Let fades and their completions run.
    private func settle(_ seconds: TimeInterval = 0.45) {
        RunLoop.current.run(until: Date().addingTimeInterval(seconds))
    }

    func testTheShownRingsSitOnThePanesFrame() throws {
        grid.apply(snapshot(focused: "a", unreadA: true))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        b.setFileDragHover(true)
        XCTAssertEqual(a.elevation, .unread)
        XCTAssertEqual(b.elevation, .fileDrop)
        for pane in [a, b] {
            let shown = pane.shownRings
            XCTAssertFalse(shown.rings.isEmpty)
            for (index, ring) in shown.rings.enumerated() {
                XCTAssertEqual(shown.frames[index], RingGeometry.frame(ring, paneSize: pane.frame.size))
                XCTAssertEqual(shown.radii[index], 12 - ring.inset)
            }
        }
    }

    func testNothingOfADragIsLeftAtThePanesEdgesAfterwards() throws {
        let t0 = CACurrentMediaTime()
        grid.apply(snapshot(focused: "a"))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        // Lift "a", hold it on the grid's right edge, take the preview, drop.
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 760, y: 300), time: t0)
        XCTAssertEqual(a.elevation, .lifted)
        XCTAssertEqual(b.elevation, .shrunk)
        grid.dwellElapsed(at: t0 + 0.2)
        var preview = snapshot(focused: "a")
        preview.panes[0].rect = LayoutRect(x: 5000, y: 0, w: 5000, h: 10000)
        preview.panes[1].rect = LayoutRect(x: 0, y: 0, w: 5000, h: 10000)
        preview.drag = GridDragPreview(source: "a")
        grid.apply(preview)
        XCTAssertEqual(a.elevation, .snapped)
        grid.pressEnded(at: CGPoint(x: 760, y: 300), time: t0 + 0.3)
        var answer = preview
        answer.drag = nil
        grid.apply(answer)
        settle()
        for pane in [a, b] {
            XCTAssertTrue(try XCTUnwrap(pane.elevation).isResting, "\(pane.paneId): \(String(describing: pane.elevation))")
            XCTAssertFalse(pane.visibleRetiredLook, "\(pane.paneId): the drag look is hidden, not just transparent")
            XCTAssertEqual(pane.dragScale, 1)
        }
        XCTAssertEqual(a.elevation, .focused)
        XCTAssertTrue(a.shownRings.rings.isEmpty, "no ring at rest")
    }

    func testADividerHiddenUnderThePointerDoesNotComeBackLit() throws {
        grid.apply(snapshot())
        let divider = try XCTUnwrap(grid.dividerView("0/1"))
        let enter = try XCTUnwrap(NSEvent.enterExitEvent(
            with: .mouseEntered, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
            context: nil, eventNumber: 0, trackingNumber: 0, userData: nil))
        divider.mouseEntered(with: enter)
        XCTAssertTrue(divider.isLit)
        // A pane drag starts while the pointer rests on the divider: it steps
        // aside and never hears the pointer leave.
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 300, y: 300))
        XCTAssertFalse(divider.isLit)
        grid.cancelDrag()
        settle(0.3)
        XCTAssertFalse(divider.isLit)
        XCTAssertEqual(divider.alphaValue, 1)
    }
}
