import AppKit
@testable import RaumTerm
import XCTest

/// The grid inside a window, so `apply` animates: the maximize and restore
/// choreography (the flying pane's lift, held dividers, landing). The window
/// is borderless and never ordered front, so nothing is shown on screen. Only
/// web-body panes, so no Ghostty surface is created.
@MainActor
final class GridWindowTests: XCTestCase {
    private var window: NSWindow!
    private var grid: GridView!

    override func setUp() {
        super.setUp()
        _ = NSApplication.shared
        window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 1000, height: 800),
            styleMask: [.borderless], backing: .buffered, defer: true
        )
        window.isReleasedWhenClosed = false
        grid = GridView(emit: { _ in })
        window.contentView?.addSubview(grid)
    }

    override func tearDown() {
        grid.tearDown()
        grid = nil
        window.close()
        window = nil
        super.tearDown()
    }

    private func snapshot(maximized: String? = nil, focused: String? = nil, animate: Bool = true) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 0, width: 800, height: 600),
            gap: 10,
            maximized: maximized,
            focused: focused,
            animate: animate ? GridAnimation(durationMs: 160) : nil,
            panes: [
                GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "ta", tabs: [GridTab(id: "ta", label: "a")]),
                GridPane(id: "b", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "tb", tabs: [GridTab(id: "tb", label: "b")]),
            ],
            dividers: [
                GridDivider(id: "0/1", orientation: .vertical,
                            rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [], index: 0),
            ],
            theme: GridThemeSpec()
        )
    }

    /// Let motions land and their timers fire.
    private func settle(_ seconds: TimeInterval = 0.5) {
        RunLoop.current.run(until: Date().addingTimeInterval(seconds))
    }

    func testTheResizeCursorIsTakenBackOffTheHandle() {
        grid.apply(snapshot(animate: false))
        func inWindow(_ x: CGFloat, _ y: CGFloat) -> CGPoint { grid.convert(CGPoint(x: x, y: y), to: nil) }
        XCTAssertFalse(grid.showsResizeCursor)
        grid.updatePointerCursor(at: inWindow(400, 300))
        XCTAssertTrue(grid.showsResizeCursor, "in the gutter between the panes")
        grid.updatePointerCursor(at: inWindow(380, 300))
        XCTAssertFalse(grid.showsResizeCursor, "back inside a pane")
        grid.updatePointerCursor(at: inWindow(400, 300))
        grid.apply(snapshot(maximized: "a", animate: false))
        grid.updatePointerCursor(at: inWindow(400, 300))
        XCTAssertFalse(grid.showsResizeCursor, "no handle while a pane is maximized")
    }

    func testTheGridIsInAWindowThatIsNotShown() {
        XCTAssertNotNil(grid.window)
        XCTAssertFalse(window.isVisible)
    }

    func testMaximizeAndRestoreFlyWithTheLiftAndLand() throws {
        grid.apply(snapshot(animate: false))
        let a = try XCTUnwrap(grid.paneView("a"))
        let divider = try XCTUnwrap(grid.dividerView("0/1"))
        XCTAssertFalse(divider.isHidden)

        grid.apply(snapshot(maximized: "a"))
        XCTAssertTrue(a.zooming, "flying, lifted")
        XCTAssertEqual(a.elevation, .zoom)
        XCTAssertTrue(divider.isHidden)
        settle()
        XCTAssertFalse(a.zooming, "landed")
        XCTAssertNotEqual(a.elevation, .zoom)

        grid.apply(snapshot())
        XCTAssertTrue(a.zooming, "flying home")
        XCTAssertTrue(divider.isHidden, "held until the restore lands")
        settle()
        XCTAssertFalse(a.zooming)
        XCTAssertFalse(divider.isHidden)
        XCTAssertNotEqual(a.elevation, .zoom)
    }

    /// Restore "a", and maximize "b" before "a" lands: "a" must not keep the
    /// lift (it would hide its unread ring and focus shadow for good).
    func testARestoreTakenOverByAMaximizeLandsWithoutTheLift() throws {
        grid.apply(snapshot(animate: false))
        let a = try XCTUnwrap(grid.paneView("a"))
        let b = try XCTUnwrap(grid.paneView("b"))
        grid.apply(snapshot(maximized: "a"))
        settle()
        grid.apply(snapshot())
        XCTAssertTrue(a.zooming, "a flies home")
        grid.apply(snapshot(maximized: "b"))
        XCTAssertFalse(a.zooming, "the flight is b's now")
        XCTAssertTrue(b.zooming)
        settle()
        XCTAssertFalse(a.zooming)
        XCTAssertFalse(b.zooming)
        XCTAssertNotEqual(a.elevation, .zoom)
        XCTAssertNotEqual(b.elevation, .zoom)
        // Restored, both rest; focusing "a" shows its focus shadow.
        grid.apply(snapshot(focused: "a"))
        settle()
        XCTAssertEqual(a.elevation, .focused)
        XCTAssertEqual(b.elevation, .rest)
    }

    /// A header hidden under the pointer (a keyboard maximize of another
    /// pane) gets no `mouseExited`: its hover ends anyway.
    func testAHiddenHeaderForgetsItsHover() throws {
        grid.apply(snapshot(animate: false))
        let a = try XCTUnwrap(grid.paneView("a"))
        a.headerView.setHovered(true)
        XCTAssertEqual(grid.hoveredPaneId, "a")
        grid.apply(snapshot(maximized: "b", animate: false))
        XCTAssertTrue(a.isHidden)
        settle(0.05)
        XCTAssertFalse(a.headerView.hovered)
        XCTAssertNil(grid.hoveredPaneId)
        grid.apply(snapshot(animate: false))
        XCTAssertFalse(a.headerView.hovered, "the controls rest after the restore")
    }
}
