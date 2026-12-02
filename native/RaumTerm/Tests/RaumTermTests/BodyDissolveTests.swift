import AppKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// A terminal travels with its pane: when the pane's size moves (maximize,
/// restore, a reflow) the terminal is fitted once, up front, for where the
/// pane is going, and the picture from before the refit dissolves over it. Real Ghostty terminals in a window
/// that is never ordered front.
@MainActor
final class BodyDissolveTests: XCTestCase {
    private var window: NSWindow!
    private var grid: GridView!

    override func setUp() {
        super.setUp()
        _ = NSApplication.shared
        gridSessions.setFactory { _ in InMemoryTerminalSession(write: { _ in }, resize: { _ in }) }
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
        gridSessions.setFactory(nil)
        gridSessions.removeAll()
        super.tearDown()
    }

    /// "a" (a native terminal) beside "b" on an 800 × 600 grid.
    private func snapshot(maximized: String? = nil, animate: Bool = true) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 0, width: 800, height: 600),
            gap: 10,
            maximized: maximized,
            animate: animate ? GridAnimation(durationMs: 160) : nil,
            panes: [
                GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "ta", tabs: [GridTab(id: "ta", sessionId: "s-a", nativeBody: true)]),
                GridPane(id: "b", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "tb", tabs: [GridTab(id: "tb", label: "b")]),
            ],
            theme: GridThemeSpec()
        )
    }

    private func settle(_ seconds: TimeInterval = 0.5) {
        RunLoop.current.run(until: Date().addingTimeInterval(seconds))
    }

    func testMaximizeAndRestoreFitUpFrontAndDissolve() throws {
        grid.apply(snapshot(animate: false))
        let a = try XCTUnwrap(grid.paneView("a"))
        let terminal = try XCTUnwrap(grid.terminal(for: "s-a"))
        let small = terminal.view.frame.size
        XCTAssertEqual(small, a.bodySize(for: a.frame.size))
        XCTAssertFalse(a.showsBodyStill)
        settle(0.3) // Ghostty presents a first frame: there is a picture to dissolve.

        grid.apply(snapshot(maximized: "a"))
        let large = a.bodySize(for: a.targetFrame.size)
        XCTAssertGreaterThan(large.width, small.width)
        XCTAssertEqual(terminal.view.frame.size, large, "fitted once, for where the pane is going")
        XCTAssertEqual(a.showsBodyStill, terminal.view.layer?.contents != nil,
                       "the old picture dissolves over it")
        settle()
        XCTAssertFalse(a.showsBodyStill)
        XCTAssertEqual(terminal.view.frame.size, large)

        grid.apply(snapshot())
        XCTAssertEqual(terminal.view.frame.size, small, "a shrink is fitted up front too")
        XCTAssertEqual(a.showsBodyStill, terminal.view.layer?.contents != nil)
        settle()
        XCTAssertFalse(a.showsBodyStill)
        XCTAssertEqual(terminal.view.frame.size, small)
    }

    func testAMoveAtOnceDropsTheStill() throws {
        grid.apply(snapshot(animate: false))
        let a = try XCTUnwrap(grid.paneView("a"))
        settle(0.3)
        grid.apply(snapshot(maximized: "a"))
        grid.apply(snapshot(animate: false))
        XCTAssertFalse(a.showsBodyStill)
    }
}
