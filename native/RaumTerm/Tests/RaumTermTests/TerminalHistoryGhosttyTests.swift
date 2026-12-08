import AppKit
import GhosttyKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// Contract 8 against real Ghostty terminals: the grid in a borderless window
/// that is never ordered front (so surfaces exist, nothing is shown), driven
/// through the C entry points the backend calls.
@MainActor
final class TerminalHistoryGhosttyTests: XCTestCase {
    private var window: NSWindow!
    private var grid: GridView!
    private var events: [[String: Any]] = []
    private let session = "h1"

    override func setUp() {
        super.setUp()
        _ = NSApplication.shared
        gridSessions.setFactory { GridRuntime.makeSession($0) }
        window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 1200, height: 800),
            styleMask: [.borderless], backing: .buffered, defer: true
        )
        window.isReleasedWhenClosed = false
        events = []
        grid = GridView(emit: { [unowned self] event in self.events.append(event.payload) })
        window.contentView?.addSubview(grid)
        GridRuntime.grid = grid
        grid.apply(GridSnapshot(
            bounds: CSSRect(x: 0, y: 0, width: 1000, height: 400),
            panes: [GridPane(
                id: "p", rect: LayoutRect(x: 0, y: 0, w: 10000, h: 10000), kind: "shell",
                activeTabId: "t", tabs: [GridTab(id: "t", sessionId: session, nativeBody: true)]
            )]
        ))
    }

    override func tearDown() {
        GridRuntime.grid = nil
        grid.tearDown()
        grid = nil
        window.close()
        window = nil
        gridSessions.setFactory(nil)
        gridSessions.removeAll()
        super.tearDown()
    }

    // MARK: Helpers

    private func terminal() throws -> GridTerminal {
        let terminal = try XCTUnwrap(grid.terminal(for: session))
        XCTAssertNotNil(terminal.surface, "a Ghostty surface in the offscreen window")
        return terminal
    }

    private func feed(_ text: String) {
        let bytes = Array(text.utf8)
        bytes.withUnsafeBufferPointer { raum_grid_feed(session, $0.baseAddress, $0.count) }
    }

    /// Ghostty has parsed what was fed and reported its scrollbar.
    private func settle(_ terminal: GridTerminal, _ seconds: TimeInterval = 0.25) {
        terminal.session.waitForPendingOutput()
        RunLoop.current.run(until: Date().addingTimeInterval(seconds))
    }

    private func wait(_ what: String, timeout: TimeInterval = 5, until done: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !done(), Date() < deadline {
            RunLoop.current.run(until: Date().addingTimeInterval(0.01))
        }
        XCTAssertTrue(done(), "timed out waiting for \(what)")
    }

    private func lines(_ range: ClosedRange<Int>, marking: Set<Int> = []) -> String {
        range.filter { $0 != 0 }.map { marking.contains($0) ? "line \($0) MATCH\r\n" : "line \($0)\r\n" }.joined()
    }

    /// A seed as the backend builds one: reset, synchronized output on, the
    /// rows, synchronized output off.
    private func seed(_ rows: String) -> String {
        "\u{1b}c\u{1b}[?2026h\u{1b}[3J\u{1b}[H\u{1b}[2J" + rows + "$ \u{1b}[?2026l"
    }

    private func events(_ type: String) -> [[String: Any]] {
        events.filter { $0["type"] as? String == type }
    }

    private func wheelUp(_ terminal: GridTerminal, lines: Int32 = 3) throws {
        let event = try XCTUnwrap(CGEvent(
            scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: lines, wheel2: 0, wheel3: 0
        ))
        terminal.view.scrollWheel(with: try XCTUnwrap(NSEvent(cgEvent: event)))
    }

    private func seedLanded(_ terminal: GridTerminal, count: Int) -> Bool {
        terminal.seedRestores == count && gridSessions.seedPhase(session) == .open
    }

    // MARK: Tests

    /// The view stays on the same rows while a deeper seed replaces them,
    /// and no frame shows the new content's bottom in between.
    func testADeeperSeedKeepsTheViewOnTheSameRows() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        terminal.view.performBindingAction("scroll_page_lines:-50")
        settle(terminal)
        let before = try XCTUnwrap(terminal.viewport)
        XCTAssertEqual(TerminalViewport(total: before.total, offset: before.offset, length: before.len).rowsBelow, 50)
        let seen = try XCTUnwrap(terminal.session.readViewportText())
        var reports: [TerminalViewport] = []
        let mirror = terminal.onViewport
        terminal.onViewport = { reports.append($0); mirror?($0) }
        events = []

        raum_grid_seed_begin(session, 300)
        feed(seed(lines(-300 ... 300)))
        raum_grid_seed_end(session)
        feed("live\r\n")
        wait("the seed to land") { seedLanded(terminal, count: 1) }
        settle(terminal)

        XCTAssertEqual(terminal.session.readViewportText(), seen, "the same rows in view")
        let after = try XCTUnwrap(terminal.viewport)
        XCTAssertGreaterThanOrEqual(after.total, before.total + 300, "300 older rows above")
        XCTAssertFalse(
            reports.contains { $0.total > before.total && $0.atBottom },
            "no frame was built at the bottom of the new content"
        )
        XCTAssertFalse(events("scroll-state").contains { $0["scrolledUp"] as? Bool == false })
        XCTAssertTrue(events("history-request").isEmpty, "a seed never asks")
        let bottom = try XCTUnwrap(terminal.session.readViewportText())
        XCTAssertFalse(bottom.contains("live"), "live output landed below, out of view")
    }

    /// A scroll that reaches the terminal after the backend's begin but
    /// before the grid starts holding scrolls (one main-thread turn) moves
    /// the frame the user sees; the restore keeps it instead of undoing it.
    func testAScrollJustAfterBeginIsKept() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        terminal.view.performBindingAction("scroll_page_lines:-50")
        settle(terminal)
        // The backend's begin, its hop to the main thread not run yet.
        guard case let .opened(generation?) = gridSessions.beginSeed(session, rows: 300) else {
            return XCTFail("a window opens")
        }
        try wheelUp(terminal)
        settle(terminal)
        let moved = try XCTUnwrap(terminal.viewport)
        let rowsBelow = TerminalViewport(total: moved.total, offset: moved.offset, length: moved.len).rowsBelow
        XCTAssertGreaterThan(rowsBelow, 50)
        let seen = try XCTUnwrap(terminal.session.readViewportText())
        grid.seedBegan(session: session, generation: generation)
        feed(seed(lines(-300 ... 300)))
        raum_grid_seed_end(session)
        wait("the seed to land") { seedLanded(terminal, count: 1) }
        settle(terminal)
        XCTAssertEqual(terminal.session.readViewportText(), seen)
        let after = try XCTUnwrap(terminal.viewport)
        XCTAssertEqual(TerminalViewport(total: after.total, offset: after.offset, length: after.len).rowsBelow, rowsBelow)
    }

    func testASeedAtTheBottomStaysAtTheBottom() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        XCTAssertEqual(terminal.viewport.map { TerminalViewport(total: $0.total, offset: $0.offset, length: $0.len).atBottom }, true)
        raum_grid_seed_begin(session, 300)
        feed(seed(lines(-300 ... 300)))
        raum_grid_seed_end(session)
        feed("live\r\n")
        wait("the seed to land") { seedLanded(terminal, count: 1) }
        settle(terminal)
        let after = try XCTUnwrap(terminal.viewport)
        XCTAssertTrue(TerminalViewport(total: after.total, offset: after.offset, length: after.len).atBottom)
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("$ live"))
    }

    /// Wheel up to the top: one request; none while sitting there; another
    /// once a deeper seed has landed and the user scrolls to its top.
    func testScrollingToTheTopAsksForHistory() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        let length = try XCTUnwrap(terminal.viewport).len
        for _ in 0 ..< 200 {
            try wheelUp(terminal)
            RunLoop.current.run(until: Date().addingTimeInterval(0.02))
            if let offset = terminal.viewport?.offset, offset <= length { break }
        }
        wait("a history request") { !events("history-request").isEmpty }
        XCTAssertEqual(events("history-request").count, 1)
        XCTAssertEqual(events("history-request").first?["sessionId"] as? String, session)
        let total = try XCTUnwrap(terminal.viewport).total
        XCTAssertEqual(events("history-request").first?["rows"] as? UInt64, total - length, "rows above the screen")
        XCTAssertGreaterThan(events("history-request").first?["maxRows"] as? Int ?? 0, 100_000, "117 columns fit tmux's depth")
        for _ in 0 ..< 20 {
            try wheelUp(terminal)
            RunLoop.current.run(until: Date().addingTimeInterval(0.02))
        }
        settle(terminal)
        XCTAssertEqual(terminal.viewport?.offset, 0)
        XCTAssertEqual(events("history-request").count, 1, "once per arrival")

        // The backend answers with 300 older rows; the user keeps going up.
        raum_grid_seed_begin(session, 300)
        feed(seed(lines(-300 ... 300)))
        raum_grid_seed_end(session)
        wait("the seed to land") { seedLanded(terminal, count: 1) }
        settle(terminal)
        XCTAssertEqual(events("history-request").count, 1, "the seed itself does not ask")
        XCTAssertGreaterThanOrEqual(terminal.viewport?.offset ?? 0, 290, "still on the old top rows")
        for _ in 0 ..< 200 {
            try wheelUp(terminal)
            RunLoop.current.run(until: Date().addingTimeInterval(0.02))
            if events("history-request").count > 1 { break }
        }
        wait("a second request") { events("history-request").count == 2 }
    }

    /// Scrolls that arrive while a seed lands wait and are replayed after the
    /// viewport is put back (momentum carries on from the same rows).
    func testScrollsDuringASeedAreReplayedAfterTheRestore() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        terminal.view.performBindingAction("scroll_page_lines:-100")
        settle(terminal)
        let before = try XCTUnwrap(terminal.viewport)
        raum_grid_seed_begin(session, 300)
        RunLoop.current.run(until: Date().addingTimeInterval(0.01))
        XCTAssertTrue(terminal.view.holdsScrolls)
        try wheelUp(terminal)
        XCTAssertEqual(terminal.view.heldScrollCount, 1)
        feed(seed(lines(-300 ... 300)))
        raum_grid_seed_end(session)
        wait("the seed to land") { seedLanded(terminal, count: 1) }
        settle(terminal)
        XCTAssertFalse(terminal.view.holdsScrolls)
        XCTAssertEqual(terminal.view.heldScrollCount, 0)
        let after = try XCTUnwrap(terminal.viewport)
        let rowsBelow = TerminalViewport(total: after.total, offset: after.offset, length: after.len).rowsBelow
        XCTAssertGreaterThan(rowsBelow, before.total - before.offset - before.len, "the held wheel scroll moved it up")
    }

    /// An open search is run again over the new content and keeps its
    /// selected match; the view stays put.
    func testASeedKeepsAnOpenSearch() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300, marking: [50, 150, 250]) + "$ ")
        settle(terminal)
        grid.search(session: session, query: "MATCH", direction: 0)
        RunLoop.current.run(until: Date().addingTimeInterval(0.3))
        grid.search(session: session, query: "MATCH", direction: 1)
        settle(terminal)
        XCTAssertEqual(terminal.search?.index, 1)
        XCTAssertEqual(terminal.search?.total, 3)
        let seen = try XCTUnwrap(terminal.session.readViewportText())
        XCTAssertTrue(seen.contains("line 150 MATCH"))
        events = []

        raum_grid_seed_begin(session, 300)
        feed(seed(lines(-300 ... 300, marking: [-100, 50, 150, 250])))
        raum_grid_seed_end(session)
        wait("the seed to land") { seedLanded(terminal, count: 1) }
        settle(terminal)
        XCTAssertEqual(terminal.search?.total, 4, "the older match is counted")
        XCTAssertEqual(terminal.search?.index, 1, "the same match stays selected")
        XCTAssertEqual(events("search-result").last?["total"] as? Int, 4)
        XCTAssertEqual(events("search-result").last?["query"] as? String, "MATCH")
        XCTAssertEqual(terminal.session.readViewportText(), seen, "the same rows in view")
        // Stepping on goes to the next older match, not back to the newest.
        grid.search(session: session, query: "MATCH", direction: 1)
        settle(terminal)
        XCTAssertEqual(terminal.search?.index, 2)
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("line 50 MATCH"))
    }

    func testASeedThatNeverEndsIsGivenUp() throws {
        let terminal = try terminal()
        feed(lines(1 ... 50))
        settle(terminal)
        guard case let .opened(generation?) = gridSessions.beginSeed(session, rows: 300) else {
            return XCTFail("a window opens")
        }
        grid.seedBegan(session: session, generation: generation)
        XCTAssertTrue(terminal.isSeeding)
        XCTAssertTrue(gridSessions.abandonSeed(session, generation: generation))
        grid.seedAbandoned(session: session, generation: generation)
        XCTAssertFalse(terminal.isSeeding)
        XCTAssertFalse(terminal.view.holdsScrolls)
        XCTAssertEqual(gridSessions.seedPhase(session), .open)
        feed("after\r\n")
        settle(terminal)
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("after"))
    }

    // MARK: Surfaces with another limit

    /// A seed deeper than the base surface holds moves the terminal to a
    /// larger one: same rows in view, the keyboard follows, no resize
    /// reaches tmux, and the old surface is gone.
    func testADeepSeedMovesTheTerminalToALargerSurface() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        terminal.view.performBindingAction("scroll_page_lines:-50")
        settle(terminal)
        window.makeFirstResponder(terminal.view)
        let old = terminal.view
        let seen = try XCTUnwrap(terminal.session.readViewportText())
        var reports: [TerminalViewport] = []
        events = []

        raum_grid_seed_begin(session, 25000)
        XCTAssertTrue(gridSessions.isPreparing(session), "the seed waits for the new surface")
        let next = try XCTUnwrap(terminal.pendingView)
        XCTAssertTrue(next.isHidden)
        let siblings = try XCTUnwrap(old.superview).subviews
        XCTAssertLessThan(try XCTUnwrap(siblings.firstIndex(of: next)), try XCTUnwrap(siblings.firstIndex(of: old)),
                          "built under the old view")
        feed(seed(lines(-2000 ... 300)))
        raum_grid_seed_end(session)
        feed("live\r\n")
        XCTAssertTrue(old.superview != nil && !old.isHidden, "the old frame stays up meanwhile")
        wait("the swap") { terminal.surfaceSwaps == 1 && gridSessions.seedPhase(session) == .open }
        let mirror = terminal.onViewport
        terminal.onViewport = { reports.append($0); mirror?($0) }
        settle(terminal)

        XCTAssertEqual(terminal.limit, 64 * ScrollbackTiers.mib)
        XCTAssertEqual(terminal.swapsAfterFrame, 1, "swapped on the new surface's frame, not the timeout")
        XCTAssertTrue(terminal.view === next)
        XCTAssertFalse(terminal.view === old)
        XCTAssertNil(old.superview)
        XCTAssertNil(old.controller, "the old surface was freed")
        XCTAssertFalse(terminal.view.isHidden)
        XCTAssertTrue(window.firstResponder === terminal.view, "the keyboard followed")
        XCTAssertEqual(grid.deepControllerLimits, [64 * ScrollbackTiers.mib])
        XCTAssertEqual(terminal.session.readViewportText(), seen, "the same rows in view")
        XCTAssertTrue(events("resize").isEmpty, "the new surface's sizes never reached tmux: \(events("resize"))")
        XCTAssertFalse(reports.contains { $0.atBottom }, "the restored rows, not the bottom")
        XCTAssertGreaterThanOrEqual(terminal.viewport?.total ?? 0, 2300)
        XCTAssertTrue(events("history-request").isEmpty)

        // The pane's control scrolls the replacement surface to the bottom.
        let button = try XCTUnwrap(grid.paneView("p")?.scrollToBottomButton)
        XCTAssertFalse(button.isHidden)
        XCTAssertTrue(button.accessibilityPerformPress())
        wait("the jump to the bottom") { button.isHidden && reports.contains { $0.atBottom } }
        feed("after\r\n")
        settle(terminal)
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("after"))
        XCTAssertTrue(terminal.viewport.map { TerminalViewport(total: $0.total, offset: $0.offset, length: $0.len).atBottom } ?? false)
    }

    /// Ghostty refuses the larger surface (contract 9): the seed goes into
    /// the terminal's own surface, which keeps working at its limit; the
    /// pane is neither blank nor frozen.
    func testARefusedDeeperSurfaceKeepsTheTerminal() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        let old = terminal.view
        grid.surfaceGate = { false }
        defer { grid.surfaceGate = nil }
        raum_grid_seed_begin(session, 25000)
        XCTAssertNil(terminal.pendingView, "no new surface")
        XCTAssertFalse(gridSessions.isPreparing(session))
        feed(seed(lines(-2000 ... 300)))
        raum_grid_seed_end(session)
        feed("live\r\n")
        wait("the seed to land") { seedLanded(terminal, count: 1) }
        settle(terminal)
        XCTAssertTrue(terminal.view === old)
        XCTAssertNotNil(terminal.surface)
        XCTAssertEqual(terminal.limit, ScrollbackTiers.base)
        XCTAssertEqual(terminal.surfaceSwaps, 0)
        XCTAssertTrue(grid.deepControllerLimits.isEmpty)
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("live"), "output still shows")
        XCTAssertGreaterThanOrEqual(terminal.viewport?.total ?? 0, 2300, "the seed landed in the old surface")
    }

    /// Back at the bottom for a while, a deep terminal says it can be
    /// released; a seed of base depth then shrinks it back.
    func testADeepTerminalGoesBackToTheBase() throws {
        let terminal = try terminal()
        let delay = GridTerminal.releaseDelay
        GridTerminal.releaseDelay = 0.3
        defer { GridTerminal.releaseDelay = delay }
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        raum_grid_seed_begin(session, 30000)
        feed(seed(lines(-2000 ... 300)))
        raum_grid_seed_end(session)
        wait("the swap") { terminal.surfaceSwaps == 1 && gridSessions.seedPhase(session) == .open }
        XCTAssertEqual(terminal.limit, 64 * ScrollbackTiers.mib)
        events = []
        feed("tick\r\n")
        wait("history-release") { !events("history-release").isEmpty }
        XCTAssertEqual(events("history-release").first?["sessionId"] as? String, session)
        RunLoop.current.run(until: Date().addingTimeInterval(0.5))
        XCTAssertEqual(events("history-release").count, 1, "once")

        raum_grid_seed_begin(session, 10000)
        feed(seed(lines(-100 ... 300)))
        raum_grid_seed_end(session)
        wait("the swap back") { terminal.surfaceSwaps == 2 && gridSessions.seedPhase(session) == .open }
        settle(terminal)
        XCTAssertEqual(terminal.limit, ScrollbackTiers.base)
        XCTAssertTrue(grid.deepControllerLimits.isEmpty, "the deep app was dropped")
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("$ "))
        XCTAssertTrue(events("resize").isEmpty)
    }

    /// The settling watchdog fires while a seed sits in a surface being
    /// built (review 7): the terminal moves to that surface — the one the
    /// session's output goes to — instead of freezing on the old one.
    func testAGivenUpSeedDuringARebuildShowsTheNewSurface() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        window.makeFirstResponder(terminal.view)
        let old = terminal.view
        var ready = false
        terminal.prepareSurface(limit: 64 * ScrollbackTiers.mib, controller: grid.controller(forLimit: 64 * ScrollbackTiers.mib)) {
            ready = true
        }
        let next = try XCTUnwrap(terminal.pendingView)
        wait("the new surface's size") { ready }
        terminal.seedBegan(901)
        feed(seed(lines(-100 ... 300)))
        settle(terminal)
        terminal.seedAbandoned(901)
        XCTAssertNil(terminal.pendingView)
        XCTAssertTrue(terminal.view === next, "the surface with the output is shown")
        XCTAssertNil(old.superview)
        XCTAssertFalse(next.isHidden)
        XCTAssertFalse(terminal.isSeeding)
        XCTAssertTrue(window.firstResponder === next, "and has the keyboard")
        feed("\u{1b}[?2026lafter\r\n")
        settle(terminal)
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("after"))
        XCTAssertEqual(terminal.limit, 64 * ScrollbackTiers.mib)
    }

    /// A seed that needs a larger surface begins while the last one is still
    /// settling (review 7): it gets the surface; the first window's view is
    /// the one kept.
    func testASeedBeginningWhileTheLastSettlesGetsItsSurface() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        raum_grid_seed_begin(session, 300)
        feed(seed(lines(1 ... 300)))
        raum_grid_seed_end(session)
        // Still on this main-thread turn: the first restore has not run.
        XCTAssertEqual(gridSessions.seedPhase(session), .settling)
        raum_grid_seed_begin(session, 25000)
        XCTAssertTrue(gridSessions.isPreparing(session))
        feed(seed(lines(-2000 ... 300)))
        raum_grid_seed_end(session)
        wait("the swap") { terminal.surfaceSwaps == 1 && gridSessions.seedPhase(session) == .open }
        settle(terminal)
        XCTAssertEqual(terminal.limit, 64 * ScrollbackTiers.mib)
        XCTAssertGreaterThanOrEqual(terminal.viewport?.total ?? 0, 2300)
        XCTAssertTrue(terminal.viewport.map { TerminalViewport(total: $0.total, offset: $0.offset, length: $0.len).atBottom } ?? false,
                      "the first window's view (the bottom) is kept")
    }

    /// A continued shell's ordinary seed (10,000 rows + 10,000 earlier) stays
    /// on the base where it fits, and a deep terminal whose last seed was
    /// ordinary never says history-release (review 7).
    func testAnOrdinarySeedStaysOnTheBase() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        let view = terminal.view
        raum_grid_seed_begin(session, 20000)
        XCTAssertFalse(gridSessions.isPreparing(session))
        feed(seed(lines(-100 ... 300)))
        raum_grid_seed_end(session)
        wait("the seed") { gridSessions.seedPhase(session) == .open && !terminal.isSeeding }
        XCTAssertTrue(terminal.view === view)
        XCTAssertEqual(terminal.limit, ScrollbackTiers.base)
        XCTAssertEqual(terminal.lastSeedRows, 20000)
    }

    /// A seed of unknown depth, or one the surface already holds, keeps it.
    func testASeedThatFitsKeepsTheSurface() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        let view = terminal.view
        for rows: Int64 in [0, 5000, 10000] {
            raum_grid_seed_begin(session, rows)
            XCTAssertFalse(gridSessions.isPreparing(session))
            feed(seed(lines(-100 ... 300)))
            raum_grid_seed_end(session)
            wait("the seed") { gridSessions.seedPhase(session) == .open && !terminal.isSeeding }
        }
        XCTAssertTrue(terminal.view === view)
        XCTAssertEqual(terminal.surfaceSwaps, 0)
    }

    /// The pane resized while the new surface was prepared: tmux hears the
    /// size it ended at, once, after the swap.
    func testAResizeDuringASwapIsReportedAfterIt() throws {
        let terminal = try terminal()
        feed(lines(1 ... 300) + "$ ")
        settle(terminal)
        let before = try XCTUnwrap(terminal.gridSize)
        events = []
        raum_grid_seed_begin(session, 25000)
        terminal.fit(to: CGSize(width: 700, height: 300))
        feed(seed(lines(-500 ... 300)))
        raum_grid_seed_end(session)
        wait("the swap") { terminal.surfaceSwaps == 1 && gridSessions.seedPhase(session) == .open }
        settle(terminal)
        let after = try XCTUnwrap(terminal.gridSize)
        XCTAssertNotEqual(after, before)
        XCTAssertEqual(events("resize").count, 1, "\(events("resize"))")
        XCTAssertEqual(events("resize").last?["cols"] as? Int, after.columns)
        XCTAssertEqual(events("resize").last?["rows"] as? Int, after.rows)
    }

    /// The deepest surface a seed of tmux's whole history gets holds it at
    /// 117 columns; the base holds what `ScrollbackTiers` says.
    func testTheSurfacesHoldWhatTheTiersSay() throws {
        let terminal = try terminal()
        let raw = try XCTUnwrap(terminal.surface.flatMap(GhosttyText.rawSurface(of:)))
        let columns = Int(ghostty_surface_size(raw).columns)
        XCTAssertGreaterThanOrEqual(columns, 110)
        XCTAssertLessThanOrEqual(columns, 125)
        let row = String(repeating: "x", count: columns - 1) + "\r\n"
        let block = String(repeating: row, count: 10000)
        // Written at the pane's width: a new surface starts at Ghostty's
        // default size (47 x 16) for some 30 ms, and rows written then wrap.
        settle(terminal)
        for _ in 0 ..< 3 { feed(block) }
        settle(terminal, 0.5)
        let base = try XCTUnwrap(terminal.viewport)
        XCTAssertGreaterThanOrEqual(Int(base.total), ScrollbackTiers.capacity(limit: ScrollbackTiers.base, columns: columns))
        XCTAssertLessThan(base.total, 30000, "the base evicts the oldest rows")

        let limit = try XCTUnwrap(ScrollbackTiers.limit(forRows: 100_000, columns: columns, screenRows: Int(base.len)))
        raum_grid_seed_begin(session, 100_000)
        feed("\u{1b}c\u{1b}[?2026h\u{1b}[3J\u{1b}[H\u{1b}[2J")
        for _ in 0 ..< 11 { feed(block) }
        feed("\u{1b}[?2026l")
        raum_grid_seed_end(session)
        wait("the swap", timeout: 15) { terminal.surfaceSwaps == 1 && gridSessions.seedPhase(session) == .open }
        settle(terminal, 0.5)
        XCTAssertEqual(terminal.limit, limit)
        let deep = try XCTUnwrap(terminal.viewport)
        XCTAssertGreaterThanOrEqual(deep.total, 100_000 + deep.len, "100,000 rows of history and the screen")
    }
}
