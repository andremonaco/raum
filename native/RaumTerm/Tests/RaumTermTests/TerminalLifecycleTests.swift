import AppKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// Terminal teardown when a tab stops being a native body (parking), and
/// the session registry's buffering around it.
@MainActor
final class TerminalLifecycleTests: XCTestCase {
    // MARK: Registry

    func testReleasedSessionsDropTheirBufferAndLateOutput() {
        let registry = GridSessionRegistry()
        registry.setFactory { _ in InMemoryTerminalSession(write: { _ in }, resize: { _ in }) }
        XCTAssertNotNil(registry.sessionForOutput("s"), "output before any snapshot is buffered")
        XCTAssertTrue(registry.holds("s"))
        registry.release("s")
        XCTAssertFalse(registry.holds("s"), "its buffer is gone")
        XCTAssertNil(registry.sessionForOutput("s"), "late output is dropped")
        XCTAssertFalse(registry.holds("s"), "and does not start a new buffer")
        // A snapshot naming it again: output is buffered for the new terminal.
        registry.expect(["s"])
        XCTAssertNotNil(registry.sessionForOutput("s"))
        XCTAssertEqual(registry.releasedCount, 0)
        // Claiming also takes it off the released list.
        registry.release("s")
        XCTAssertNotNil(registry.claim("s"))
        XCTAssertNotNil(registry.sessionForOutput("s"))
    }

    func testTheReleasedListIsBounded() {
        let registry = GridSessionRegistry()
        for index in 0 ..< 600 { registry.release("s\(index)") }
        XCTAssertEqual(registry.releasedCount, 512)
        registry.release("s599")
        XCTAssertEqual(registry.releasedCount, 512, "no duplicates")
        registry.removeAll()
        XCTAssertEqual(registry.releasedCount, 0)
    }

    // MARK: Grid

    func testAParkedTabLosesItsTerminalAndComesBackWithAFreshOne() throws {
        gridSessions.setFactory { _ in InMemoryTerminalSession(write: { _ in }, resize: { _ in }) }
        let host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        let grid = GridView(emit: { _ in })
        host.addSubview(grid)
        defer {
            grid.tearDown()
            gridSessions.setFactory(nil)
            gridSessions.removeAll()
        }
        func snapshot(native: Bool, visible: Bool = true) -> GridSnapshot {
            GridSnapshot(
                bounds: CSSRect(x: 0, y: 0, width: 800, height: 600),
                panes: [GridPane(
                    id: "a", rect: LayoutRect(x: 0, y: 0, w: 10000, h: 10000), kind: "claude-code",
                    visible: visible, activeTabId: "t",
                    tabs: [GridTab(id: "t", sessionId: "s1", nativeBody: native)]
                )]
            )
        }

        grid.apply(snapshot(native: true))
        XCTAssertEqual(grid.terminalSessionIds, ["s1"])
        let first = try XCTUnwrap(grid.paneView("a")?.bodyView.subviews.first { $0 is TerminalView })

        // Hidden for a while, then parked: the terminal goes.
        grid.apply(snapshot(native: true, visible: false))
        XCTAssertEqual(grid.terminalSessionIds, ["s1"], "hidden keeps its state")
        grid.apply(snapshot(native: false, visible: false))
        XCTAssertTrue(grid.terminalSessionIds.isEmpty)
        XCTAssertNil(first.superview)
        XCTAssertNil((first as? TerminalView)?.controller, "its surface was freed")
        XCTAssertFalse(gridSessions.holds("s1"), "no buffered output kept")
        XCTAssertNil(gridSessions.sessionForOutput("s1"), "late output is dropped")

        // Shown again as a native body (decoding expects it first, as
        // `raum_grid_apply` does): a new terminal, a new session.
        gridSessions.expect(["s1"])
        grid.apply(snapshot(native: true))
        XCTAssertEqual(grid.terminalSessionIds, ["s1"])
        let second = try XCTUnwrap(grid.paneView("a")?.bodyView.subviews.first { $0 is TerminalView })
        XCTAssertFalse(second === first)
        XCTAssertTrue(gridSessions.holds("s1"))

        // A tab that leaves the snapshot entirely is released the same way.
        grid.apply(GridSnapshot(bounds: CSSRect(x: 0, y: 0, width: 800, height: 600)))
        XCTAssertTrue(grid.terminalSessionIds.isEmpty)
        XCTAssertFalse(gridSessions.holds("s1"))
    }
}
