@testable import RaumTerm
import XCTest

/// Contract 10: finding the commands an agent suggested in the viewport's
/// text, and where their run buttons go.
final class SuggestedCommandTests: XCTestCase {
    private func locate(_ texts: [String], in rows: [String]) -> [CommandHit] {
        let commands = texts.enumerated().map { GridCommand(index: $0.offset, text: $0.element) }
        return CommandLocator.locate(commands, rows: rows)
    }

    func testACommandIsFoundOnItsRowAndTheButtonGoesAfterIt() {
        let hits = locate(["git status --short"], in: [
            "● Run these yourself:",
            "",
            "  git status --short",
            "",
        ])
        XCTAssertEqual(hits, [CommandHit(index: 0, row: 2, column: 20)])
    }

    func testTheNewestOccurrenceWins() {
        let hits = locate(["make test"], in: [
            "  make test",
            "⏺ Ran it, then run it again:",
            "  make test",
            "> ",
        ])
        XCTAssertEqual(hits.map(\.row), [2])
    }

    func testAShorterCommandIsNotFoundInsideALongerOne() {
        let hits = locate(["git status", "git status --short | head -5"], in: [
            "  git status",
            "  git status --short | head -5",
        ])
        XCTAssertEqual(hits, [
            CommandHit(index: 0, row: 0, column: 12),
            CommandHit(index: 1, row: 1, column: 30),
        ])
        // With nowhere else to go, the short one has no button.
        XCTAssertEqual(locate(["git status", "git status --short"], in: ["git status --short"]).map(\.index), [1])
    }

    func testACommandMustStandOnItsOwn() {
        XCTAssertTrue(locate(["git log"], in: ["see git logs here"]).isEmpty)
        XCTAssertTrue(locate(["ls"], in: ["tools"]).isEmpty)
        XCTAssertTrue(locate(["make"], in: ["./make"]).isEmpty)
        XCTAssertTrue(locate(["cat README"], in: ["cat README.md"]).isEmpty)
        // Prose around it is fine, and so is the full stop ending a sentence.
        XCTAssertEqual(locate(["npm test"], in: ["Run ! npm test."]).map(\.column), [14])
        XCTAssertEqual(locate(["npm test"], in: ["$ npm test # quick"]).map(\.column), [10])
    }

    func testRunsOfBlanksMatchAndOnlyTheFirstLineIsLookedFor() {
        XCTAssertEqual(locate(["ls  -la"], in: ["  ls -la"]).map(\.column), [8])
        XCTAssertEqual(locate(["ls -la"], in: ["ls    -la"]).map(\.column), [9])
        XCTAssertTrue(locate(["ls -la"], in: ["ls-la"]).isEmpty)
        let heredoc = "\ncat <<'EOF' > notes.txt\nhello\nEOF"
        XCTAssertEqual(locate([heredoc], in: ["  cat <<'EOF' > notes.txt", "  hello", "  EOF"]),
                       [CommandHit(index: 0, row: 0, column: 25)])
        XCTAssertTrue(locate(["   \n  "], in: ["anything"]).isEmpty)
    }

    func testTheButtonStaysOnTheReplyAfterRaumRanTheCommand() {
        let command = "echo \"The moon owes me three pancakes.\""
        // Codex: the reply, then raum's `!` run echoing it below.
        let hits = locate([command], in: [
            "• echo \"The moon owes me three pancakes.\"",
            "",
            "• You ran /bin/sh '/tmp/raum-cmd-W3nyvz/run'",
            "  └ raum$ echo \"The moon owes me three pancakes.\"",
            "    The moon owes me three pancakes.",
        ])
        XCTAssertEqual(hits, [CommandHit(index: 0, row: 0, column: 41)])
        // A narrow pane wrapped after the prompt.
        XCTAssertEqual(locate(["make test"], in: ["make test", "⎿ raum$", "  make test"]).map(\.row), [0])
        // The echo alone, its reply scrolled away: no button.
        XCTAssertTrue(locate(["make test"], in: ["⎿  raum$ make test", "ok"]).isEmpty)
        // Any other prompt is the reply's own.
        XCTAssertEqual(locate(["make test"], in: ["$ make test"]).map(\.row), [0])
        XCTAssertEqual(locate(["make test"], in: ["myraum$ make test"]).map(\.row), [0])
    }

    func testAWrappedCommandIsFollowedOntoTheNextRows() {
        let command = "gh pr create --title \"A long title\" --body done"
        let hits = locate([command], in: [
            "  gh pr create --title \"A long",
            "    title\" --body done",
            "",
        ])
        XCTAssertEqual(hits, [CommandHit(index: 0, row: 1, column: 22)])
        // A soft wrap splits a word without a blank.
        XCTAssertEqual(locate(["echo abcdef"], in: ["echo abc", "def"]),
                       [CommandHit(index: 0, row: 1, column: 3)])
        // Text that goes on differently is not the command.
        XCTAssertTrue(locate([command], in: ["  gh pr create --title \"A long", "  story"]).isEmpty)
    }

    func testColumnsCountWideCharacters() {
        XCTAssertEqual(locate(["echo 日本"], in: ["→ echo 日本"]).map(\.column), [11])
    }

    func testButtonsSitOneCellAfterTheTextInsideTheTerminal() {
        let cell = CGSize(width: 8, height: 18)
        let size = CGSize(width: 400, height: 200)
        let frame = CommandOverlayView.frame(for: CommandHit(index: 0, row: 2, column: 10), cell: cell, in: size)
        XCTAssertEqual(frame, CGRect(x: 96, y: 37, width: 22, height: 16))
        // At the right edge it moves in.
        let edge = CommandOverlayView.frame(for: CommandHit(index: 0, row: 0, column: 48), cell: cell, in: size)
        XCTAssertEqual(edge?.maxX, 396)
        // A row past the bottom has no button.
        XCTAssertNil(CommandOverlayView.frame(for: CommandHit(index: 0, row: 11, column: 0), cell: cell, in: size))
    }

    func testCommandsDecodeLeniently() throws {
        let json = """
        { "panes": [{ "id": "a", "tabs": [{ "id": "t", "commands": [
          { "index": 0, "text": "make", "open": true, "run": "Run in a terminal" },
          { "text": "no index" },
          { "index": 2, "text": "ls", "open": "yes", "run": 7 },
          { "index": 3, "text": "pwd", "run": "" }
        ] }, { "id": "u" }] }] }
        """
        let snapshot = try XCTUnwrap(GridSnapshot.decode(json))
        let tabs = snapshot.panes[0].tabs
        XCTAssertEqual(tabs[0].commands, [
            GridCommand(index: 0, text: "make", open: true, run: "Run in a terminal"),
            GridCommand(index: 2, text: "ls"),
            GridCommand(index: 3, text: "pwd"),
        ])
        XCTAssertEqual(tabs[1].commands, [])
    }

    func testThePressEventNamesTheCommandAndWhereAMenuGoes() throws {
        let event = GridEvent.commandPress(pane: "a", tab: "t", index: 3, menu: true, x: 120, y: 64.5)
        let json = try XCTUnwrap(event.json)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
        XCTAssertEqual(object["type"] as? String, "command-press")
        XCTAssertEqual(object["pane"] as? String, "a")
        XCTAssertEqual(object["tab"] as? String, "t")
        XCTAssertEqual(object["index"] as? Int, 3)
        XCTAssertEqual(object["menu"] as? Bool, true)
        XCTAssertEqual(object["x"] as? Double, 120)
        XCTAssertEqual(object["y"] as? Double, 64.5)
        XCTAssertEqual(Set(object.keys), ["type", "pane", "tab", "index", "menu", "x", "y"])
    }
}
