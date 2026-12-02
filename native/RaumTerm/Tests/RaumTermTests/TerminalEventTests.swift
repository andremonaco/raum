import AppKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// Contract 7 on the grid, without a window (so no Ghostty surface): event
/// payloads, which terminals are native (shells now too), and the events a
/// terminal's view reports through the grid.
@MainActor
final class TerminalEventTests: XCTestCase {
    private var host: NSView!
    private var grid: GridView!
    private var events: [[String: Any]] = []

    override func setUp() {
        super.setUp()
        gridSessions.setFactory { _ in InMemoryTerminalSession(write: { _ in }, resize: { _ in }) }
        host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        events = []
        grid = GridView(emit: { [unowned self] event in self.events.append(event.payload) })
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

    private func snapshot(native: Bool = true) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 0, width: 800, height: 600),
            panes: [
                GridPane(id: "sh", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "t1", tabs: [GridTab(id: "t1", sessionId: "s-shell", nativeBody: native)]),
                GridPane(id: "cx", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "codex",
                         activeTabId: "t2", tabs: [GridTab(id: "t2", sessionId: "s-codex", nativeBody: native)]),
            ]
        )
    }

    private func decode(_ event: GridEvent) throws -> [String: Any] {
        let json = try XCTUnwrap(event.json)
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
    }

    private func events(_ type: String) -> [[String: Any]] {
        events.filter { $0["type"] as? String == type }
    }

    // MARK: Payloads

    func testContract7Payloads() throws {
        let result = try decode(.searchResult(sessionId: "s", query: "Fehler \"x\" / ü", total: 12, index: 3))
        XCTAssertEqual(result["type"] as? String, "search-result")
        XCTAssertEqual(result["sessionId"] as? String, "s")
        XCTAssertEqual(result["query"] as? String, "Fehler \"x\" / ü", "the query round-trips exactly")
        XCTAssertEqual(result["total"] as? Int, 12)
        XCTAssertEqual(result["index"] as? Int, 3)
        let ended = try decode(.searchResult(sessionId: "s", query: "", total: 0, index: -1))
        XCTAssertEqual(ended["query"] as? String, "", "present, empty, when the search ended")

        let scroll = try decode(.scrollState(sessionId: "s", scrolledUp: true))
        XCTAssertEqual(scroll["type"] as? String, "scroll-state")
        XCTAssertEqual(scroll["scrolledUp"] as? Bool, true)

        let drop = try decode(.fileDrop(pane: "p", tab: "t", paths: ["/a b/c.png", "/d"]))
        XCTAssertEqual(drop["type"] as? String, "file-drop")
        XCTAssertEqual(drop["pane"] as? String, "p")
        XCTAssertEqual(drop["tab"] as? String, "t")
        XCTAssertEqual(drop["paths"] as? [String], ["/a b/c.png", "/d"])

        let header = try decode(.contextMenu(pane: "p", tab: "t", x: 1, y: 2))
        XCTAssertEqual(header["area"] as? String, "header")
        XCTAssertNil(header["hasSelection"])
        XCTAssertNil(header["link"])

        let body = try decode(.contextMenu(pane: "p", tab: "t", x: 1, y: 2,
                                           area: .body(hasSelection: true, link: "https://raum.dev")))
        XCTAssertEqual(body["type"] as? String, "context-menu")
        XCTAssertEqual(body["area"] as? String, "body")
        XCTAssertEqual(body["hasSelection"] as? Bool, true)
        XCTAssertEqual(body["link"] as? String, "https://raum.dev")
        let noLink = try decode(.contextMenu(pane: "p", tab: nil, x: 1, y: 2, area: .body(hasSelection: false, link: nil)))
        XCTAssertTrue(noLink["link"] is NSNull, "link is null, not missing")
        XCTAssertEqual(noLink["hasSelection"] as? Bool, false)
    }

    // MARK: Shells on native terminals

    func testShellTabsGetNativeTerminalsLikeAgents() throws {
        grid.apply(snapshot())
        XCTAssertEqual(grid.terminalSessionIds, ["s-shell", "s-codex"])
        let shell = try XCTUnwrap(grid.terminal(for: "s-shell"))
        XCTAssertTrue(grid.registeredDraggedTypes.contains(.fileURL), "the grid takes Finder drops")
        XCTAssertFalse(shell.view.registeredDraggedTypes.contains(.fileURL), "not the terminal itself")
        XCTAssertEqual(grid.kind(ofSession: "s-shell"), .shell)
        XCTAssertEqual(grid.kind(ofSession: "s-codex"), .codex)
        XCTAssertTrue(grid.paneView("sh")?.hasNativeBody ?? false)
    }

    // MARK: Search and actions

    func testSearchWithoutATerminalAnswersNoMatches() {
        grid.apply(snapshot(native: false))
        grid.search(session: "s-shell", query: "foo", direction: 0)
        grid.search(session: "nope", query: "bar", direction: 1)
        grid.search(session: "nope", query: nil, direction: 0)
        let results = events("search-result")
        XCTAssertEqual(results.count, 3)
        XCTAssertEqual(results.map { $0["sessionId"] as? String }, ["s-shell", "nope", "nope"])
        XCTAssertEqual(results.map { $0["query"] as? String }, ["foo", "bar", ""], "each names the call's query")
        XCTAssertTrue(results.allSatisfy { $0["total"] as? Int == 0 && $0["index"] as? Int == -1 })
    }

    func testEverySearchCallIsAnswered() throws {
        grid.apply(snapshot())
        // No surface without a window: nothing can be counted, but each call
        // still gets its answer, and an empty query ends the search.
        grid.search(session: "s-codex", query: "error", direction: 0)
        XCTAssertNotNil(grid.terminal(for: "s-codex")?.search)
        grid.search(session: "s-codex", query: "error", direction: 1)
        grid.search(session: "s-codex", query: "", direction: 0)
        XCTAssertNil(grid.terminal(for: "s-codex")?.search)
        XCTAssertEqual(events("search-result").count, 3)
        XCTAssertEqual(events("search-result").map { $0["query"] as? String }, ["error", "error", ""])
        XCTAssertEqual(events("search-result").last?["index"] as? Int, -1)
    }

    /// A terminal that goes while searched (parked, tab closed) answers its
    /// search as over, naming it.
    func testATerminalLeavingAnswersItsSearchByName() {
        grid.apply(snapshot())
        grid.search(session: "s-codex", query: "error", direction: 0)
        events = []
        grid.apply(snapshot(native: false))
        let answers = events("search-result")
        XCTAssertEqual(answers.count, 1)
        XCTAssertEqual(answers.first?["sessionId"] as? String, "s-codex")
        XCTAssertEqual(answers.first?["query"] as? String, "error")
        XCTAssertEqual(answers.first?["total"] as? Int, 0)
        XCTAssertEqual(answers.first?["index"] as? Int, -1)
    }

    /// Without a window no surface is ever built: the size wait holds
    /// nothing and ends with the terminal.
    func testATerminalWithoutAWindowEndsItsSizeWait() {
        grid.apply(snapshot())
        XCTAssertTrue(gridSessions.isAwaitingFirstSize("s-shell"))
        grid.apply(GridSnapshot(bounds: CSSRect(x: 0, y: 0, width: 800, height: 600)))
        XCTAssertFalse(gridSessions.isAwaitingFirstSize("s-shell"))
    }

    // MARK: Terminal events

    func testScrollStateIsReportedOnChangeAndResetWhenTheTerminalGoes() throws {
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s-codex"))
        let button = try XCTUnwrap(grid.paneView("cx")?.scrollToBottomButton)
        terminal.scrollbarChanged(TerminalScrollbar(total: 500, offset: 460, len: 40))
        XCTAssertTrue(events("scroll-state").isEmpty, "at the bottom")
        XCTAssertTrue(button.isHidden)
        terminal.scrollbarChanged(TerminalScrollbar(total: 500, offset: 100, len: 40))
        terminal.scrollbarChanged(TerminalScrollbar(total: 500, offset: 50, len: 40))
        XCTAssertEqual(events("scroll-state").count, 1)
        XCTAssertEqual(events("scroll-state").last?["sessionId"] as? String, "s-codex")
        XCTAssertEqual(events("scroll-state").last?["scrolledUp"] as? Bool, true)
        XCTAssertFalse(button.isHidden)
        XCTAssertEqual(button.accessibilityLabel(), "Scroll to bottom")
        let point = button.convert(CGPoint(x: button.bounds.midX, y: button.bounds.midY), to: host)
        XCTAssertTrue(grid.hitTest(point) === button)
        // Parked: the terminal goes, and with it the scrolled-up viewport.
        grid.apply(snapshot(native: false))
        XCTAssertEqual(events("scroll-state").count, 2)
        XCTAssertEqual(events("scroll-state").last?["scrolledUp"] as? Bool, false)
        XCTAssertTrue(button.isHidden)
    }

    func testARightClickOnTheBodyReportsTheBodyMenu() throws {
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s-shell"))
        let event = try XCTUnwrap(NSEvent.mouseEvent(
            with: .rightMouseDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
            context: nil, eventNumber: 0, clickCount: 1, pressure: 1
        ))
        terminal.view.rightMouseDown(with: event)
        let menu = try XCTUnwrap(events("context-menu").last)
        XCTAssertEqual(menu["pane"] as? String, "sh")
        XCTAssertEqual(menu["tab"] as? String, "t1")
        XCTAssertEqual(menu["area"] as? String, "body")
        XCTAssertEqual(menu["hasSelection"] as? Bool, false)
        XCTAssertTrue(menu["link"] is NSNull)
        XCTAssertNil(terminal.view.menu(for: event), "no native menu")
    }

    func testDroppedFileURLsBecomeAbsolutePaths() {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        pasteboard.writeObjects([
            URL(fileURLWithPath: "/tmp/with space.png") as NSURL,
            URL(string: "https://example.com")! as NSURL,
        ])
        XCTAssertEqual(GridView.filePaths(on: pasteboard), ["/tmp/with space.png"])
    }

    func testImageOnlyClipboards() {
        let pasteboard = NSPasteboard.withUniqueName()
        defer { pasteboard.releaseGlobally() }
        pasteboard.clearContents()
        XCTAssertEqual(Clipboard.content(pasteboard), .empty)
        let image = NSImage(size: CGSize(width: 2, height: 2))
        image.lockFocus()
        NSColor.red.setFill()
        NSRect(x: 0, y: 0, width: 2, height: 2).fill()
        image.unlockFocus()
        pasteboard.writeObjects([image])
        XCTAssertEqual(Clipboard.content(pasteboard), .imageOnly)
        pasteboard.clearContents()
        pasteboard.setString("hello", forType: .string)
        XCTAssertEqual(Clipboard.content(pasteboard), .text)
        pasteboard.clearContents()
        pasteboard.writeObjects([URL(fileURLWithPath: "/tmp/shot.png") as NSURL, image])
        XCTAssertEqual(Clipboard.content(pasteboard), .text, "a copied file pastes as its path")
    }
}
