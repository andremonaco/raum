import AppKit
import GhosttyKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// Contract 7's behaviour against real Ghostty terminals, in a borderless
/// window that is never ordered front: keys, the keyboard hand-off, search,
/// counting, copy-on-select, actions and file drags.
@MainActor
final class TerminalBehaviourTests: XCTestCase {
    private var window: NSWindow!
    private var web: FakeWKWebView!
    private var grid: GridView!
    private var events: [[String: Any]] = []

    /// Stands in for the webview: `GridView.webView()` finds it by class name.
    final class FakeWKWebView: NSView {
        override var acceptsFirstResponder: Bool { true }
    }

    override func setUp() {
        super.setUp()
        _ = NSApplication.shared
        gridSessions.setFactory { GridRuntime.makeSession($0) }
        window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 1200, height: 800),
            styleMask: [.borderless], backing: .buffered, defer: true
        )
        window.isReleasedWhenClosed = false
        web = FakeWKWebView(frame: CGRect(x: 0, y: 0, width: 1200, height: 800))
        window.contentView?.addSubview(web)
        events = []
        grid = GridView(emit: { [unowned self] event in self.events.append(event.payload) })
        window.contentView?.addSubview(grid)
        GridRuntime.grid = grid
        grid.apply(snapshot())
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

    /// A codex pane "a" showing `session` and a shell pane "b"; `focused`.
    private func snapshot(session: String = "s1", focused: String? = "a", extraTab: Bool = false) -> GridSnapshot {
        var tabs = [GridTab(id: "t1", sessionId: "s1", nativeBody: true)]
        if extraTab { tabs.append(GridTab(id: "t2", sessionId: "s2", nativeBody: true)) }
        return GridSnapshot(
            bounds: CSSRect(x: 0, y: 0, width: 1000, height: 400),
            focused: focused,
            panes: [
                GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "codex",
                         activeTabId: session == "s1" ? "t1" : "t2", tabs: tabs),
                GridPane(id: "b", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "t3", tabs: [GridTab(id: "t3", sessionId: "s3", nativeBody: true)]),
            ]
        )
    }

    private func terminal(_ session: String = "s1") throws -> GridTerminal {
        let terminal = try XCTUnwrap(grid.terminal(for: session))
        XCTAssertNotNil(terminal.surface)
        return terminal
    }

    private func feed(_ session: String, _ text: String) {
        let bytes = Array(text.utf8)
        bytes.withUnsafeBufferPointer { raum_grid_feed(session, $0.baseAddress, $0.count) }
    }

    private func settle(_ terminal: GridTerminal, _ seconds: TimeInterval = 0.25) {
        terminal.session.waitForPendingOutput()
        RunLoop.current.run(until: Date().addingTimeInterval(seconds))
    }

    private func wait(_ what: String, timeout: TimeInterval = 3, until done: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !done(), Date() < deadline {
            RunLoop.current.run(until: Date().addingTimeInterval(0.01))
        }
        XCTAssertTrue(done(), "timed out waiting for \(what)")
    }

    private func events(_ type: String) -> [[String: Any]] {
        events.filter { $0["type"] as? String == type }
    }

    /// Everything the session typed, in order.
    private func typed(_ session: String) -> [UInt8] {
        events("input").filter { $0["sessionId"] as? String == session }.flatMap { event -> [UInt8] in
            Array(Data(base64Encoded: event["base64"] as? String ?? "") ?? Data())
        }
    }

    private func lines(_ range: ClosedRange<Int>, marking: Set<Int> = []) -> String {
        range.map { marking.contains($0) ? "line \($0) MATCH\r\n" : "line \($0)\r\n" }.joined()
    }

    private func key(_ keyCode: UInt16, _ characters: String, _ flags: NSEvent.ModifierFlags = []) throws -> NSEvent {
        try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: characters,
            charactersIgnoringModifiers: characters, isARepeat: false, keyCode: keyCode
        ))
    }

    // MARK: Sizes

    /// A new terminal's surface reports Ghostty's default size first: only
    /// its real size reaches the backend.
    func testANewTerminalReportsOnlyItsRealSize() throws {
        let terminal = try terminal("s1")
        wait("the first size") { !events("resize").filter { $0["sessionId"] as? String == "s1" }.isEmpty }
        RunLoop.current.run(until: Date().addingTimeInterval(0.6))
        let sizes = events("resize").filter { $0["sessionId"] as? String == "s1" }
            .map { GridSize(columns: $0["cols"] as? Int ?? 0, rows: $0["rows"] as? Int ?? 0) }
        let real = try XCTUnwrap(terminal.gridSize)
        XCTAssertNotEqual(real, GridSize(columns: 47, rows: 16))
        XCTAssertEqual(sizes, [real], "one report, the pane's size")
        XCTAssertFalse(gridSessions.isAwaitingFirstSize("s1"))
    }

    // MARK: Keys

    /// Shift+Enter in a harness pane goes through Ghostty's input path, so
    /// it cannot overtake text typed just before it (review finding).
    func testInjectedKeysQueueBehindTypedText() throws {
        let terminal = try terminal()
        settle(terminal)
        events = []
        for _ in 0 ..< 20 {
            XCTAssertTrue(try XCTUnwrap(terminal.surface).sendText("abc"))
            terminal.type(TerminalKeys.shiftEnter(for: .codex) ?? [])
        }
        wait("the input") { typed("s1").count >= 20 * (3 + 7) }
        let expected = Array(repeating: Array("abc".utf8) + Array("\u{1b}[13;2u".utf8), count: 20).flatMap { $0 }
        XCTAssertEqual(typed("s1"), expected, "every Shift+Enter after its text")
    }

    /// The grid's key interception: Shift+Enter in a codex terminal that has
    /// the keyboard becomes `ESC [ 13 ; 2 u`; in a shell it is Ghostty's.
    func testShiftEnterIsRewrittenForTheFocusedHarnessTerminal() throws {
        let codex = try terminal("s1")
        let shell = try terminal("s3")
        settle(codex)
        events = []
        let shiftEnter = try key(TerminalKeys.returnKeyCode, "\r", .shift)
        XCTAssertTrue(window.firstResponder === codex.view, "the focused pane's terminal took the keyboard")
        window.makeFirstResponder(web)
        XCTAssertFalse(grid.handleTerminalKey(shiftEnter), "no grid terminal has the keyboard")
        window.makeFirstResponder(codex.view)
        XCTAssertTrue(grid.handleTerminalKey(shiftEnter))
        wait("the input") { !typed("s1").isEmpty }
        XCTAssertEqual(typed("s1"), Array("\u{1b}[13;2u".utf8))
        XCTAssertFalse(grid.handleTerminalKey(try key(TerminalKeys.returnKeyCode, "\r")), "plain Enter is Ghostty's")
        window.makeFirstResponder(shell.view)
        XCTAssertFalse(grid.handleTerminalKey(shiftEnter), "shells keep Ghostty's encoding")
    }

    // MARK: Keyboard hand-off

    func testBlurHandsTheKeyboardToTheWebAndFocusTakesItBack() throws {
        let codex = try terminal("s1")
        window.makeFirstResponder(codex.view)
        grid.perform(session: "s1", action: "blur")
        XCTAssertTrue(window.firstResponder === web, "the webview has the keyboard")
        XCTAssertTrue(grid.keyboard.blurred)
        // A key that still finds the terminal first responder goes to the web.
        window.makeFirstResponder(codex.view)
        XCTAssertTrue(grid.handKeyToWebIfBlurred(try key(0, "a")))
        XCTAssertTrue(window.firstResponder === web)
        // `focus` is refused unless the window is key; the offscreen window
        // never is, so the hand-off stays.
        grid.perform(session: "s1", action: "focus")
        XCTAssertTrue(grid.keyboard.blurred)
        XCTAssertTrue(window.firstResponder === web)
        // A press in a pane ends it.
        _ = grid.handlePointerDown(
            try XCTUnwrap(NSEvent.mouseEvent(
                with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1
            )),
            hit: codex.view
        )
        XCTAssertFalse(grid.keyboard.blurred)
        // `blur` while the web already has the keyboard starts no hand-off.
        window.makeFirstResponder(web)
        grid.perform(session: "s1", action: "blur")
        XCTAssertFalse(grid.keyboard.blurred)
    }

    /// The web tab menu's Rename… (`rename`, contract 9): the tab showing
    /// the session edits its label in place; the field takes the keyboard
    /// from a `blur` hand-off, and its commit is reported as a double-click
    /// rename's is.
    func testRenameOpensTheNativeEditor() throws {
        var snap = snapshot()
        snap.panes[0].tabs[0].renamable = true
        grid.apply(snap)
        let codex = try terminal("s1")
        window.makeFirstResponder(codex.view)
        grid.perform(session: "s1", action: "blur")
        XCTAssertTrue(grid.keyboard.blurred)
        grid.perform(session: "s1", action: "rename")
        let tab = try XCTUnwrap(grid.paneView("a")?.headerView.tabView("t1"))
        let editor = try XCTUnwrap(tab.renameEditor)
        XCTAssertFalse(grid.keyboard.blurred, "the field takes the keyboard")
        XCTAssertNotNil(editor.field.currentEditor(), "the field has the keyboard")
        editor.field.stringValue = "renamed"
        editor.finish(commit: true)
        XCTAssertFalse(tab.isRenaming)
        XCTAssertEqual(events("tab-rename").last?["label"] as? String, "renamed")
        XCTAssertEqual(events("tab-rename").last?["tab"] as? String, "t1")
        XCTAssertTrue(window.firstResponder === codex.view, "the keyboard goes back to the terminal")
        // A tab that is not renamable (the shell pane's) opens nothing.
        grid.perform(session: "s3", action: "rename")
        XCTAssertFalse(grid.isRenaming)
    }

    /// The find bar has the keyboard (blur), then Cmd+T opens a tab in the
    /// same pane: its terminal takes the keyboard (review finding).
    func testANewTabAfterABlurTakesTheKeyboard() throws {
        let codex = try terminal("s1")
        window.makeFirstResponder(codex.view)
        grid.perform(session: "s1", action: "blur")
        XCTAssertTrue(window.firstResponder === web)
        // The same pane, same terminal: the hand-off holds.
        grid.apply(snapshot(focused: "a"))
        XCTAssertTrue(window.firstResponder === web)
        grid.apply(snapshot(session: "s2", focused: "a", extraTab: true))
        let added = try terminal("s2")
        XCTAssertTrue(window.firstResponder === added.view, "the new tab's terminal has the keyboard")
        XCTAssertFalse(grid.keyboard.blurred)
    }

    // MARK: Search

    /// A step within the first-selection wait of a new search goes after
    /// it: Ghostty's selection and the reported index agree (review finding).
    func testAStepRightAfterANewSearchWaitsForItsFirstSelection() throws {
        let terminal = try terminal()
        feed("s1", lines(1 ... 300, marking: [50, 150, 250]))
        settle(terminal)
        grid.search(session: "s1", query: "MATCH", direction: 0)
        XCTAssertTrue(terminal.hasPendingSelection)
        grid.search(session: "s1", query: "MATCH", direction: 1)
        XCTAssertEqual(terminal.search?.index, 1)
        XCTAssertTrue(terminal.hasPendingSelection, "the step waits with it")
        wait("the selection") { !terminal.hasPendingSelection }
        settle(terminal)
        let view = try XCTUnwrap(terminal.session.readViewportText())
        XCTAssertTrue(view.contains("line 150 MATCH"), "Ghostty selected the second-newest match: \(view)")
        XCTAssertFalse(view.contains("line 250 MATCH"))
    }

    /// Past either end a step wraps: Ghostty's search is started again and
    /// selects the other end.
    func testSteppingPastAnEndWraps() throws {
        let terminal = try terminal()
        feed("s1", lines(1 ... 300, marking: [50, 150, 250]))
        settle(terminal)
        grid.search(session: "s1", query: "MATCH", direction: 0)
        grid.search(session: "s1", query: "MATCH", direction: 1)
        grid.search(session: "s1", query: "MATCH", direction: 1)
        wait("the selection") { !terminal.hasPendingSelection }
        settle(terminal)
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("line 50 MATCH"))
        events = []
        grid.search(session: "s1", query: "MATCH", direction: 1)
        XCTAssertEqual(events("search-result").last?["index"] as? Int, 0, "past the oldest: the newest")
        wait("the wrapped selection") { !terminal.hasPendingSelection }
        settle(terminal)
        let newest = try XCTUnwrap(terminal.session.readViewportText())
        XCTAssertTrue(newest.contains("line 250 MATCH"), "Ghostty selected the newest: \(newest)")
        XCTAssertFalse(newest.contains("line 50 MATCH"))
        grid.search(session: "s1", query: "MATCH", direction: -1)
        XCTAssertEqual(events("search-result").last?["index"] as? Int, 2, "past the newest: the oldest")
        wait("the wrapped selection") { !terminal.hasPendingSelection }
        settle(terminal)
        let oldest = try XCTUnwrap(terminal.session.readViewportText())
        XCTAssertTrue(oldest.contains("line 50 MATCH"), "Ghostty selected the oldest: \(oldest)")
        XCTAssertEqual(events("search-result").map { $0["total"] as? Int }, [3, 3])
    }

    /// Matches that arrive while a wrap's first selection waits are counted
    /// when it fires: the index stays on the match Ghostty selected (the
    /// newest of all), not shifted by the new ones (rev8 M2).
    func testOutputDuringAWrapKeepsTheIndexOnGhosttysSelection() throws {
        let terminal = try terminal()
        feed("s1", lines(1 ... 300, marking: [50, 150, 250]))
        settle(terminal)
        grid.search(session: "s1", query: "MATCH", direction: 0)
        grid.search(session: "s1", query: "MATCH", direction: 1)
        grid.search(session: "s1", query: "MATCH", direction: 1)
        wait("the selection") { !terminal.hasPendingSelection }
        settle(terminal)
        grid.search(session: "s1", query: "MATCH", direction: 1)
        XCTAssertTrue(terminal.hasPendingSelection, "the wrap waits for Ghostty")
        feed("s1", lines(301 ... 303, marking: [302]))
        terminal.session.waitForPendingOutput()
        wait("the wrapped selection") { !terminal.hasPendingSelection }
        XCTAssertEqual(terminal.search?.total, 4)
        XCTAssertEqual(terminal.search?.index, 0, "the newest, as Ghostty selected it")
        settle(terminal, 0.6)
        XCTAssertEqual(terminal.search?.index, 0, "a later recount does not shift it")
        XCTAssertEqual(events("search-result").last?["index"] as? Int, 0)
        XCTAssertEqual(events("search-result").last?["total"] as? Int, 4)
        let view = try XCTUnwrap(terminal.session.readViewportText())
        XCTAssertTrue(view.contains("line 302 MATCH"), "Ghostty shows the newest match: \(view)")
    }

    /// An open search is counted again while output arrives, once more
    /// right after it starts, and after `clear` (review findings).
    func testOpenSearchesAreRecounted() throws {
        let terminal = try terminal()
        feed("s1", lines(1 ... 100, marking: [10, 20]))
        settle(terminal)
        grid.search(session: "s1", query: "MATCH", direction: 0)
        RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        XCTAssertEqual(terminal.search?.total, 2)
        XCTAssertEqual(terminal.search?.index, 0)
        events = []
        feed("s1", lines(101 ... 103, marking: [101, 103]))
        wait("a recount") { (events("search-result").last?["total"] as? Int) == 4 }
        XCTAssertEqual(events("search-result").last?["index"] as? Int, 2, "the selected match is older by the two new ones")
        XCTAssertEqual(events("search-result").last?["query"] as? String, "MATCH", "a recount names its search")
        events = []
        grid.perform(session: "s1", action: "clear")
        wait("a recount after clear") { (events("search-result").last?["total"] as? Int) == 0 }
        XCTAssertEqual(events("search-result").last?["query"] as? String, "MATCH")
    }

    /// Every answer names the query it describes, so the web can tell a
    /// recount of an older search from the answer to its newest one.
    func testAnswersNameTheirQuery() throws {
        let terminal = try terminal()
        feed("s1", lines(1 ... 50, marking: [10, 20]))
        settle(terminal)
        grid.search(session: "s1", query: "MATCH", direction: 0)
        grid.search(session: "s1", query: "line 2", direction: 0)
        grid.search(session: "s1", query: "line 2", direction: 1)
        grid.search(session: "s1", query: nil, direction: 0)
        let answers = events("search-result")
        XCTAssertEqual(answers.map { $0["query"] as? String }, ["MATCH", "line 2", "line 2", ""])
        XCTAssertEqual(answers.map { $0["total"] as? Int }, [2, 11, 11, 0], "line 2, line 20 … line 29")
        XCTAssertEqual(answers.last?["index"] as? Int, -1)
    }

    func testTearingTheGridDownAnswersOpenSearches() throws {
        let terminal = try terminal()
        feed("s1", lines(1 ... 10, marking: [5]))
        settle(terminal)
        grid.search(session: "s1", query: "MATCH", direction: 0)
        events = []
        grid.tearDown()
        let answers = events("search-result")
        XCTAssertEqual(answers.count, 1)
        XCTAssertEqual(answers.first?["sessionId"] as? String, "s1")
        XCTAssertEqual(answers.first?["query"] as? String, "MATCH", "the search that ended")
        XCTAssertEqual(answers.first?["total"] as? Int, 0)
        XCTAssertEqual(answers.first?["index"] as? Int, -1)
        grid = GridView(emit: { _ in })
    }

    // MARK: Suggested commands (contract 10)

    /// A suggested command on screen gets a run button one cell after its
    /// text; a press names the command and where a menu goes, under the
    /// button, a right-click asks for the menu, and the button goes with the
    /// commands.
    func testASuggestedCommandOnScreenGetsARunButton() throws {
        let terminal = try terminal()
        feed("s1", "\u{1b}[H\u{1b}[2J● Run this yourself:\r\n\r\n  git status --short\r\n")
        settle(terminal)
        var snap = snapshot()
        snap.panes[0].tabs[0].commands = [GridCommand(index: 4, text: "git status --short")]
        grid.apply(snap)
        let pane = try XCTUnwrap(grid.panes["a"])
        let cell = try XCTUnwrap(terminal.viewportText()).cell
        let button = try XCTUnwrap(pane.commandOverlay.button(for: 4))
        XCTAssertEqual(
            button.frame,
            CommandOverlayView.frame(for: CommandHit(index: 4, row: 2, column: 20), cell: cell,
                                     in: pane.commandOverlay.bounds.size)
        )
        let host = try XCTUnwrap(pane.superview)
        let center = host.convert(NSPoint(x: button.frame.midX, y: button.frame.midY), from: pane.commandOverlay)
        XCTAssertTrue(pane.hitTest(center) === button)
        // Beside the button the terminal takes the pointer.
        let beside = host.convert(NSPoint(x: 2, y: button.frame.midY), from: pane.commandOverlay)
        XCTAssertTrue(pane.hitTest(beside)?.isDescendant(of: terminal.view) == true)

        XCTAssertEqual(button.name, "Run…")
        XCTAssertTrue(button.accessibilityPerformPress())
        let press = try XCTUnwrap(events("command-press").last)
        XCTAssertEqual(press["pane"] as? String, "a")
        XCTAssertEqual(press["tab"] as? String, "t1")
        XCTAssertEqual(press["index"] as? Int, 4)
        XCTAssertEqual(press["menu"] as? Bool, false)
        let anchor = grid.windowCSSRect(of: button)
        XCTAssertEqual(press["x"] as? Double, Double(anchor.minX))
        XCTAssertEqual(press["y"] as? Double, Double(anchor.maxY + 4))
        XCTAssertGreaterThan(anchor.width, 0)

        // Once the user chose where, the button says so; a right-click asks
        // for the menu all the same.
        snap.panes[0].tabs[0].commands[0].run = "Run in a terminal"
        grid.apply(snap)
        XCTAssertEqual(button.name, "Run in a terminal — right-click to choose where")
        XCTAssertTrue(button.accessibilityPerformShowMenu())
        let menu = try XCTUnwrap(events("command-press").last)
        XCTAssertEqual(menu["index"] as? Int, 4)
        XCTAssertEqual(menu["menu"] as? Bool, true)

        // Scrolled off by new output, the button goes, and with the commands.
        feed("s1", String(repeating: "more\r\n", count: 80))
        settle(terminal)
        grid.refreshCommandButtons()
        XCTAssertNil(pane.commandOverlay.button(for: 4))
        grid.apply(snapshot())
        XCTAssertTrue(pane.commandOverlay.buttonFrames.isEmpty)
        XCTAssertNil(grid.commandScan, "no timer without commands")
    }

    /// The C surface read by reflection is the live one: its text is what
    /// was written, and counts are Ghostty's (non-overlapping, ASCII case
    /// folded, soft wraps joined).
    func testCountingAndRowsReadTheLiveSurface() throws {
        let terminal = try terminal()
        let raw = try XCTUnwrap(terminal.surface.flatMap(GhosttyText.rawSurface(of:)))
        let columns = Int(ghostty_surface_size(raw).columns)
        feed("s1", "\u{1b}[H\u{1b}[2Jfirst row here\r\nmatch MATCH Match\r\n")
        // A match split by a soft wrap still counts once.
        feed("s1", String(repeating: "-", count: columns - 3) + "match\r\n")
        settle(terminal)
        XCTAssertEqual(GhosttyText.viewportRow(raw, row: 0), "first row here")
        XCTAssertEqual(terminal.countMatches("match"), 4)
        XCTAssertEqual(terminal.countMatches("aa"), 0)
    }

    // MARK: Copy on select

    func testAMouseSelectionIsCopiedOnRelease() throws {
        let terminal = try terminal()
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("raum-test-\(UUID().uuidString)"))
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        terminal.selectionPasteboard = pasteboard
        feed("s1", "\u{1b}[H\u{1b}[2Jcopy this text please\r\n")
        settle(terminal)
        let raw = try XCTUnwrap(terminal.surface.flatMap(GhosttyText.rawSurface(of:)))
        let size = ghostty_surface_size(raw)
        let scale = window.backingScaleFactor
        let cellWidth = CGFloat(size.cell_width_px) / scale
        let rowMiddle = CGFloat(size.cell_height_px) / scale / 2
        func point(column: Int) -> NSPoint {
            let local = NSPoint(
                x: cellWidth * (CGFloat(column) + 0.5),
                y: terminal.view.isFlipped ? rowMiddle : terminal.view.bounds.height - rowMiddle
            )
            return terminal.view.convert(local, to: nil)
        }
        func mouse(_ type: NSEvent.EventType, column: Int) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(
                with: type, location: point(column: column), modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1
            ))
        }
        terminal.view.mouseDown(with: try mouse(.leftMouseDown, column: 0))
        terminal.view.mouseDragged(with: try mouse(.leftMouseDragged, column: 4))
        terminal.view.mouseUp(with: try mouse(.leftMouseUp, column: 8))
        XCTAssertEqual(pasteboard.string(forType: .string)?.hasPrefix("copy"), true,
                       "copied: \(pasteboard.string(forType: .string) ?? "nothing")")
    }

    // MARK: Links

    /// One plain click on a URL opens it; a drag across it, a double click
    /// and a click beside it open nothing.
    func testAPlainClickOpensTheLinkUnderIt() throws {
        let terminal = try terminal()
        var opened: [URL] = []
        terminal.links.open = { opened.append($0) }
        feed("s1", "\u{1b}[H\u{1b}[2Jsee https://example.com/pull/88 now\r\n")
        settle(terminal)
        let raw = try XCTUnwrap(terminal.surface.flatMap(GhosttyText.rawSurface(of:)))
        let size = ghostty_surface_size(raw)
        let scale = window.backingScaleFactor
        let cellWidth = CGFloat(size.cell_width_px) / scale
        let rowMiddle = CGFloat(size.cell_height_px) / scale / 2
        func mouse(
            _ type: NSEvent.EventType, column: Int, clicks: Int = 1, flags: NSEvent.ModifierFlags = []
        ) throws -> NSEvent {
            let local = NSPoint(
                x: cellWidth * (CGFloat(column) + 0.5),
                y: terminal.view.isFlipped ? rowMiddle : terminal.view.bounds.height - rowMiddle
            )
            return try XCTUnwrap(NSEvent.mouseEvent(
                with: type, location: terminal.view.convert(local, to: nil), modifierFlags: flags, timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: clicks, pressure: 1
            ))
        }

        terminal.view.mouseDown(with: try mouse(.leftMouseDown, column: 10))
        terminal.view.mouseUp(with: try mouse(.leftMouseUp, column: 10))
        XCTAssertEqual(opened.map(\.absoluteString), ["https://example.com/pull/88"])

        opened = []
        terminal.view.mouseDown(with: try mouse(.leftMouseDown, column: 1))
        terminal.view.mouseUp(with: try mouse(.leftMouseUp, column: 1))
        XCTAssertTrue(opened.isEmpty, "a click beside the link")

        terminal.view.mouseDown(with: try mouse(.leftMouseDown, column: 6))
        terminal.view.mouseDragged(with: try mouse(.leftMouseDragged, column: 10))
        terminal.view.mouseUp(with: try mouse(.leftMouseUp, column: 14))
        XCTAssertTrue(opened.isEmpty, "a drag selects")

        terminal.view.mouseDown(with: try mouse(.leftMouseDown, column: 10, clicks: 2))
        terminal.view.mouseUp(with: try mouse(.leftMouseUp, column: 10, clicks: 2))
        XCTAssertTrue(opened.isEmpty, "a double click")

        terminal.view.mouseDown(with: try mouse(.leftMouseDown, column: 10, flags: .shift))
        terminal.view.mouseUp(with: try mouse(.leftMouseUp, column: 10, flags: .shift))
        XCTAssertTrue(opened.isEmpty, "a modified click is Ghostty's")
    }

    // MARK: Actions

    /// Unknown actions and sessions do nothing; a known action acts.
    func testUnknownActionsDoNothingAndKnownOnesAct() throws {
        let terminal = try terminal()
        feed("s1", lines(1 ... 50))
        settle(terminal)
        let before = terminal.session.readViewportText()
        events = []
        grid.perform(session: "s1", action: "explode")
        grid.perform(session: "nope", action: "clear")
        settle(terminal)
        XCTAssertEqual(terminal.session.readViewportText(), before)
        XCTAssertTrue(events.isEmpty)
        grid.perform(session: "s1", action: "scroll-to-top")
        settle(terminal)
        XCTAssertEqual(terminal.viewport?.offset, 0, "scrolled to the top")
        grid.perform(session: "s1", action: "clear")
        settle(terminal)
        XCTAssertNotEqual(terminal.session.readViewportText(), before, "cleared")
    }

    // MARK: File drags

    /// A drag of files onto a native body: the view takes it (`copy`), the
    /// harness pane lights up, a drop reports the absolute paths; a drag
    /// without files is refused.
    /// A point of the grid (top-left grid points) in window coordinates.
    private func windowPoint(_ x: CGFloat, _ y: CGFloat) -> NSPoint {
        grid.convert(NSPoint(x: x, y: grid.bounds.height - y), to: nil)
    }

    /// Files from Finder over the grid (contract 9): the grid takes every
    /// file drag in its bounds. A pane's header or native body takes the
    /// drop for its active tab (a harness pane wears the file-drop look); a
    /// gutter refuses it.
    func testFilesDroppedOnAPaneGoToItsActiveTab() throws {
        _ = try terminal("s1")
        XCTAssertTrue(grid.registeredDraggedTypes.contains(.fileURL), "the grid is the destination")
        let urls = [URL(fileURLWithPath: "/tmp/a b.png"), URL(fileURLWithPath: "/tmp/c")]
        let body = FileDrag(urls: urls, at: windowPoint(250, 250))
        defer { body.release() }
        XCTAssertEqual(grid.draggingEntered(body), .copy)
        XCTAssertTrue(grid.paneView("a")?.fileDragHover ?? false, "the harness pane lights up")
        XCTAssertEqual(grid.draggingUpdated(body), .copy)
        XCTAssertTrue(grid.prepareForDragOperation(body))
        XCTAssertTrue(grid.performDragOperation(body))
        XCTAssertFalse(grid.paneView("a")?.fileDragHover ?? true)
        let drop = try XCTUnwrap(events("file-drop").last)
        XCTAssertEqual(drop["pane"] as? String, "a")
        XCTAssertEqual(drop["tab"] as? String, "t1")
        XCTAssertEqual(drop["paths"] as? [String], ["/tmp/a b.png", "/tmp/c"])

        // The header is the pane too.
        let header = FileDrag(urls: urls, at: windowPoint(250, 15))
        defer { header.release() }
        XCTAssertEqual(grid.draggingEntered(header), .copy)
        XCTAssertTrue(grid.performDragOperation(header))
        XCTAssertEqual(events("file-drop").last?["pane"] as? String, "a")

        // A shell takes the drop without the look.
        let shell = FileDrag(urls: urls, at: windowPoint(750, 250))
        defer { shell.release() }
        XCTAssertEqual(grid.draggingUpdated(shell), .copy)
        XCTAssertFalse(grid.paneView("b")?.fileDragHover ?? true, "never the look on shells, as on the web")
        XCTAssertFalse(grid.paneView("a")?.fileDragHover ?? true, "the look follows the pointer")
        XCTAssertTrue(grid.performDragOperation(shell))
        XCTAssertEqual(events("file-drop").last?["pane"] as? String, "b")
        XCTAssertEqual(events("file-drop").count, 3)
    }

    /// Where a file drop is refused: the gutter between panes, a pane whose
    /// active tab has no terminal, a spotlight pane, web UI over the grid,
    /// and a drag that carries no files, promised files (Photos, Mail)
    /// included.
    func testFileDropsAreRefusedWhereNothingWouldTakeThem() throws {
        _ = try terminal("s1")
        let urls = [URL(fileURLWithPath: "/tmp/x")]
        func refused(_ drag: FileDrag, _ why: String) {
            XCTAssertEqual(grid.draggingEntered(drag), [], why)
            XCTAssertFalse(grid.prepareForDragOperation(drag), why)
            XCTAssertFalse(grid.performDragOperation(drag), why)
            XCTAssertFalse(grid.panes.values.contains { $0.fileDragHover }, why)
        }
        let gutter = FileDrag(urls: urls, at: windowPoint(500, 250))
        defer { gutter.release() }
        refused(gutter, "the gutter")
        let text = FileDrag(urls: [URL(string: "https://example.com")!], at: windowPoint(250, 250))
        defer { text.release() }
        refused(text, "no files")
        let promised = FileDrag(promising: NSFilePromiseReceiver.readableDraggedTypes, at: windowPoint(250, 250))
        defer { promised.release() }
        refused(promised, "promised files")
        grid.setOverlays(holes: [WebHole(rect: CGRect(x: 200, y: 200, width: 100, height: 100))], veils: [])
        let underMenu = FileDrag(urls: urls, at: windowPoint(250, 250))
        defer { underMenu.release() }
        refused(underMenu, "web UI over the grid")
        grid.setOverlays(holes: [], veils: [])
        var noSession = snapshot()
        noSession.panes[1].tabs = [GridTab(id: "t3")]
        grid.apply(noSession)
        let blank = FileDrag(urls: urls, at: windowPoint(750, 250))
        defer { blank.release() }
        refused(blank, "a tab without a terminal")
        var spotlight = snapshot()
        spotlight.panes[0].spotlight = true
        grid.apply(spotlight)
        let other = FileDrag(urls: urls, at: windowPoint(250, 250))
        defer { other.release() }
        refused(other, "a spotlight pane")
        XCTAssertTrue(events("file-drop").isEmpty)
    }

    /// The design rests on how AppKit picks a drag's destination: the
    /// frontmost view under the pointer registered for the types (its
    /// private `_hitTest:dragTypes:`), not `hitTest`. With the grid
    /// registered, no file drag inside its bounds reaches the webview: not
    /// over a header, a gutter or a see-through body either, and no drag of
    /// promised files (which the grid refuses).
    func testTheWebviewNeverGetsAFileDragOverTheGrid() throws {
        let selector = NSSelectorFromString("_hitTest:dragTypes:")
        let content = try XCTUnwrap(window.contentView)
        guard content.responds(to: selector) else { throw XCTSkip("AppKit's drag lookup is not reachable") }
        web.registerForDraggedTypes(GridView.fileDragTypes)
        XCTAssertEqual(Set(grid.registeredDraggedTypes), Set(GridView.fileDragTypes))
        var noSession = snapshot()
        noSession.panes[1].tabs = [GridTab(id: "t3")]
        grid.apply(noSession)
        typealias Lookup = @convention(c) (AnyObject, Selector, UnsafeMutablePointer<NSPoint>, NSSet) -> NSView?
        let lookup = unsafeBitCast(content.method(for: selector), to: Lookup.self)
        let files = NSSet(array: [NSPasteboard.PasteboardType.fileURL.rawValue])
        let promises = NSSet(array: NSFilePromiseReceiver.readableDraggedTypes)
        func destination(_ x: CGFloat, _ y: CGFloat, _ types: NSSet = files) -> NSView? {
            var point = content.superview?.convert(windowPoint(x, y), from: nil) ?? windowPoint(x, y)
            return lookup(content, selector, &point, types)
        }
        for (x, y, what) in [(250, 250, "a native body"), (250, 15, "a header"), (500, 250, "the gutter"),
                             (750, 250, "a see-through body")] as [(CGFloat, CGFloat, String)] {
            XCTAssertTrue(destination(x, y) === grid, "\(what): the grid")
            XCTAssertTrue(destination(x, y, promises) === grid, "\(what), promised files: the grid")
        }
        XCTAssertTrue(destination(500, 600) === web, "below the grid's bounds: the webview")
        XCTAssertTrue(destination(500, 600, promises) === web)
    }

    /// A drop while panes move (a reflow, a maximize: 200–300 ms) goes to
    /// the pane drawn under the pointer, not to the one whose slot is
    /// there at the end of the motion.
    func testAFileDropMidMotionGoesToThePaneAsDrawn() throws {
        _ = try terminal("s1")
        _ = try terminal("s3")
        var swapped = snapshot()
        swapped.animate = GridAnimation(durationMs: 400)
        swapped.panes[0].rect = LayoutRect(x: 5000, y: 0, w: 5000, h: 10000)
        swapped.panes[1].rect = LayoutRect(x: 0, y: 0, w: 5000, h: 10000)
        grid.apply(swapped)
        let a = try XCTUnwrap(grid.paneView("a"))
        let now = CACurrentMediaTime()
        XCTAssertTrue(a.isMoving(at: now), "on its way to the right")
        let left = NSPoint(x: 150, y: grid.bounds.height - 250)
        XCTAssertTrue(a.drawnFrame(at: now).contains(left), "still drawn on the left")
        XCTAssertFalse(a.frame.contains(left), "its slot is on the right")
        XCTAssertEqual(grid.fileDropTarget(at: left, now: now)?.paneId, "a", "the pane as drawn")
        XCTAssertEqual(grid.fileDropTarget(at: left, now: now + 1)?.paneId, "b", "once the motion is over")
        let drag = FileDrag(urls: [URL(fileURLWithPath: "/tmp/x")], at: windowPoint(150, 250))
        defer { drag.release() }
        XCTAssertEqual(grid.draggingUpdated(drag), .copy)
        XCTAssertTrue(a.fileDragHover, "the look on the pane under the pointer")
        XCTAssertTrue(grid.performDragOperation(drag))
        XCTAssertEqual(events("file-drop").last?["pane"] as? String, "a")
        XCTAssertEqual(events("file-drop").last?["tab"] as? String, "t1")
    }

    /// While a tab is being renamed no file drop lands anywhere over the
    /// grid, and never in the label: the rename field edits with its own
    /// editor, which is not registered for files (AppKit hands a file drag
    /// over it to the grid) and refuses any drag carrying them.
    func testFileDropsAreRefusedWhileATabIsRenamed() throws {
        var snap = snapshot()
        snap.panes[0].tabs[0].renamable = true
        grid.apply(snap)
        _ = try terminal("s1")
        grid.perform(session: "s1", action: "rename")
        let tab = try XCTUnwrap(grid.paneView("a")?.headerView.tabView("t1"))
        let editor = try XCTUnwrap(tab.renameEditor)
        let fieldEditor = try XCTUnwrap(editor.field.currentEditor() as? RenameFieldEditor, "its own editor")
        let label = editor.field.stringValue
        XCTAssertTrue(grid.isEditingText)
        let urls = [URL(fileURLWithPath: "/tmp/x")]
        for (x, y, what) in [(250, 250, "its pane's body"), (750, 250, "another pane")] as [(CGFloat, CGFloat, String)] {
            let drag = FileDrag(urls: urls, at: windowPoint(x, y))
            defer { drag.release() }
            XCTAssertEqual(grid.draggingEntered(drag), [], what)
            XCTAssertFalse(grid.prepareForDragOperation(drag), what)
            XCTAssertFalse(grid.performDragOperation(drag), what)
        }
        XCTAssertFalse(grid.panes.values.contains { $0.fileDragHover })

        // Over the field itself.
        let center = editor.field.convert(NSPoint(x: editor.field.bounds.midX, y: editor.field.bounds.midY), to: nil)
        XCTAssertFalse(fieldEditor.registeredDraggedTypes.contains(.fileURL))
        let onField = FileDrag(urls: urls, at: center)
        defer { onField.release() }
        XCTAssertEqual(fieldEditor.draggingEntered(onField), [])
        XCTAssertEqual(fieldEditor.draggingUpdated(onField), [])
        let promised = FileDrag(promising: NSFilePromiseReceiver.readableDraggedTypes, at: center)
        defer { promised.release() }
        XCTAssertEqual(fieldEditor.draggingUpdated(promised), [])
        let selector = NSSelectorFromString("_hitTest:dragTypes:")
        let content = try XCTUnwrap(window.contentView)
        if content.responds(to: selector) {
            typealias Lookup = @convention(c) (AnyObject, Selector, UnsafeMutablePointer<NSPoint>, NSSet) -> NSView?
            let lookup = unsafeBitCast(content.method(for: selector), to: Lookup.self)
            var point = content.superview?.convert(center, from: nil) ?? center
            let files = NSSet(array: [NSPasteboard.PasteboardType.fileURL.rawValue])
            XCTAssertTrue(lookup(content, selector, &point, files) === grid, "a file drag over the field: the grid's")
            let mixed = NSSet(array: [NSPasteboard.PasteboardType.fileURL.rawValue,
                                      NSPasteboard.PasteboardType.string.rawValue])
            let destination = lookup(content, selector, &point, mixed)
            XCTAssertTrue(destination === grid || destination === fieldEditor, "files with text: refused either way")
        }
        XCTAssertEqual(editor.field.stringValue, label, "nothing pasted into the label")
        XCTAssertTrue(events("file-drop").isEmpty)

        // The rename over, drops land again.
        editor.finish(commit: false)
        XCTAssertFalse(grid.isEditingText)
        let after = FileDrag(urls: urls, at: windowPoint(250, 250))
        defer { after.release() }
        XCTAssertEqual(grid.draggingEntered(after), .copy)
    }

    /// A drag's pasteboard, on a pasteboard of its own (never the user's).
    final class FileDrag: NSObject, NSDraggingInfo {
        let pasteboard = NSPasteboard(name: NSPasteboard.Name("raum-test-drag-\(UUID().uuidString)"))

        let location: NSPoint

        init(urls: [URL], at location: NSPoint = .zero) {
            self.location = location
            super.init()
            pasteboard.clearContents()
            pasteboard.writeObjects(urls.map { $0 as NSURL })
        }

        /// A drag of promised files only: the types, no file URL.
        init(promising types: [String], at location: NSPoint = .zero) {
            self.location = location
            super.init()
            let types = types.map { NSPasteboard.PasteboardType($0) }
            pasteboard.declareTypes(types, owner: nil)
            for type in types { pasteboard.setData(Data(), forType: type) }
        }

        func release() { pasteboard.releaseGlobally() }

        var draggingDestinationWindow: NSWindow? { nil }
        var draggingSourceOperationMask: NSDragOperation { .copy }
        var draggingLocation: NSPoint { location }
        var draggedImageLocation: NSPoint { .zero }
        var draggedImage: NSImage? { nil }
        var draggingPasteboard: NSPasteboard { pasteboard }
        var draggingSource: Any? { nil }
        var draggingSequenceNumber: Int { 1 }
        func slideDraggedImage(to _: NSPoint) {}
        var draggingFormation: NSDraggingFormation {
            get { .default }
            set {}
        }
        var animatesToDestination: Bool {
            get { false }
            set {}
        }
        var numberOfValidItemsForDrop: Int {
            get { 1 }
            set {}
        }
        func enumerateDraggingItems(
            options _: NSDraggingItemEnumerationOptions = [], for _: NSView?, classes _: [AnyClass],
            searchOptions _: [NSPasteboard.ReadingOptionKey: Any] = [:],
            using _: (NSDraggingItem, Int, UnsafeMutablePointer<ObjCBool>) -> Void
        ) {}
        var springLoadingHighlight: NSSpringLoadingHighlight { .none }
        func resetSpringLoading() {}
    }
}
