import AppKit
import GhosttyKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// Contract 7's pure parts: the key table by pane kind (and that Ghostty
/// takes the bindings), search state as Ghostty steps it, match counting,
/// scroll-state changes, actions, links and copy-on-select.
@MainActor
final class TerminalFeatureTests: XCTestCase {
    // MARK: Keys by kind

    private func chord(
        _ keyCode: UInt16, _ character: String = "",
        shift: Bool = false, control: Bool = false, option: Bool = false, command: Bool = false
    ) -> KeyChord {
        KeyChord(keyCode: keyCode, character: character, shift: shift, control: control, option: option, command: command)
    }

    func testShiftEnterIsWhatEachHarnessReads() {
        let shiftEnter = chord(36, "\r", shift: true)
        let none: () -> ClipboardContent = { .empty }
        XCTAssertEqual(TerminalKeys.rewrite(shiftEnter, kind: .codex, clipboard: none), Array("\u{1b}[13;2u".utf8))
        XCTAssertEqual(TerminalKeys.rewrite(shiftEnter, kind: .claudeCode, clipboard: none), [0x1B, 0x0D])
        XCTAssertEqual(TerminalKeys.rewrite(shiftEnter, kind: .opencode, clipboard: none), [0x1B, 0x0D])
        // The keypad's Enter is Enter too (`ev.key === "Enter"` on the web).
        XCTAssertEqual(TerminalKeys.rewrite(chord(76, "\u{3}", shift: true), kind: .codex, clipboard: none),
                       Array("\u{1b}[13;2u".utf8))
        // Shells and unknown kinds keep Ghostty's encoding.
        XCTAssertNil(TerminalKeys.rewrite(shiftEnter, kind: .shell, clipboard: none))
        XCTAssertNil(TerminalKeys.rewrite(shiftEnter, kind: .other, clipboard: none))
        // Only plain Shift+Enter.
        XCTAssertNil(TerminalKeys.rewrite(chord(36, shift: true, option: true), kind: .codex, clipboard: none))
        XCTAssertNil(TerminalKeys.rewrite(chord(36, shift: true, command: true), kind: .claudeCode, clipboard: none))
        XCTAssertNil(TerminalKeys.rewrite(chord(36, shift: true, control: true), kind: .claudeCode, clipboard: none))
        XCTAssertNil(TerminalKeys.rewrite(chord(36), kind: .claudeCode, clipboard: none), "Enter alone")
    }

    func testCommandVWithAnImageOnlyClipboardSendsCtrlVToHarnesses() {
        let paste = chord(9, "v", command: true)
        XCTAssertEqual(TerminalKeys.rewrite(paste, kind: .claudeCode, clipboard: { .imageOnly }), [0x16])
        XCTAssertEqual(TerminalKeys.rewrite(paste, kind: .codex, clipboard: { .imageOnly }), [0x16])
        XCTAssertEqual(TerminalKeys.rewrite(paste, kind: .opencode, clipboard: { .imageOnly }), [0x16])
        // Text (or a copied file's path) goes through Ghostty's own paste.
        XCTAssertNil(TerminalKeys.rewrite(paste, kind: .claudeCode, clipboard: { .text }))
        XCTAssertNil(TerminalKeys.rewrite(paste, kind: .claudeCode, clipboard: { .empty }))
        XCTAssertNil(TerminalKeys.rewrite(chord(9, "v", shift: true, command: true), kind: .codex, clipboard: { .imageOnly }))
        // A shell never gets agent rewrites, and its clipboard is not read.
        var read = false
        XCTAssertNil(TerminalKeys.rewrite(paste, kind: .shell, clipboard: { read = true; return .imageOnly }))
        XCTAssertFalse(read)
        // Nor is it read for other keys.
        XCTAssertNil(TerminalKeys.rewrite(chord(8, "c", command: true), kind: .codex, clipboard: { read = true; return .imageOnly }))
        XCTAssertFalse(read)
    }

    func testPaneKinds() {
        XCTAssertEqual(TerminalKind("shell"), .shell)
        XCTAssertEqual(TerminalKind("claude-code"), .claudeCode)
        XCTAssertEqual(TerminalKind("codex"), .codex)
        XCTAssertEqual(TerminalKind("opencode"), .opencode)
        XCTAssertEqual(TerminalKind("empty"), .other)
        XCTAssertTrue(TerminalKind("codex").isAgent)
        XCTAssertFalse(TerminalKind("shell").isAgent)
        XCTAssertFalse(TerminalKind("").isAgent)
    }

    /// The editing chords, byte for byte.
    func testEditingChordsSendTheirBytes() {
        let table = Dictionary(uniqueKeysWithValues: TerminalKeys.naturalEditing.map { ($0.trigger, $0.bytes) })
        XCTAssertEqual(table, [
            "alt+arrow_left": Array("\u{1b}b".utf8),
            "alt+arrow_right": Array("\u{1b}f".utf8),
            "alt+backspace": [0x1B, 0x7F],
            "alt+delete": Array("\u{1b}d".utf8),
            "super+arrow_left": [0x01],
            "super+arrow_right": [0x05],
            "super+backspace": [0x15],
        ])
        XCTAssertEqual(TerminalKeys.textAction([0x1B, 0x62]), "text:\\x1b\\x62")
        XCTAssertTrue(TerminalKeys.keybinds.contains("alt+backspace=text:\\x1b\\x7f"))
    }

    // MARK: Ghostty's view of the configuration

    /// A configuration loaded by Ghostty itself, with its diagnostics.
    private func ghosttyConfig(_ text: String) throws -> (ghostty_config_t, [String]) {
        _ = Appearance().makeController() // initializes Ghostty
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("raum-test-\(UUID().uuidString).conf")
        try text.write(to: url, atomically: true, encoding: .utf8)
        defer { try? FileManager.default.removeItem(at: url) }
        let config = try XCTUnwrap(ghostty_config_new())
        ghostty_config_load_file(config, url.path)
        ghostty_config_finalize(config)
        let diagnostics = (0 ..< ghostty_config_diagnostics_count(config)).compactMap { index in
            ghostty_config_get_diagnostic(config, index).message.map { String(cString: $0) }
        }
        return (config, diagnostics)
    }

    private func trigger(_ config: ghostty_config_t, _ action: String) -> (key: UInt32, mods: UInt32)? {
        let found = action.withCString { ghostty_config_trigger(config, $0, UInt(strlen($0))) }
        guard found.tag == GHOSTTY_TRIGGER_PHYSICAL, found.key.physical.rawValue != 0 else { return nil }
        return (found.key.physical.rawValue, found.mods.rawValue)
    }

    private func expectedTrigger(_ trigger: String) -> (key: UInt32, mods: UInt32) {
        let parts = trigger.split(separator: "+")
        let mods: UInt32 = parts.first == "alt" ? GHOSTTY_MODS_ALT.rawValue : GHOSTTY_MODS_SUPER.rawValue
        let key: ghostty_input_key_e = switch parts.last {
        case "arrow_left": GHOSTTY_KEY_ARROW_LEFT
        case "arrow_right": GHOSTTY_KEY_ARROW_RIGHT
        case "backspace": GHOSTTY_KEY_BACKSPACE
        default: GHOSTTY_KEY_DELETE
        }
        return (key.rawValue, mods)
    }

    func testGhosttyBindsEveryEditingChordToItsBytes() throws {
        let controller = Appearance().makeController()
        XCTAssertNil(controller.lastConfigurationIssue, "Ghostty accepted every line")
        let (config, diagnostics) = try ghosttyConfig(controller.renderedConfig)
        defer { ghostty_config_free(config) }
        XCTAssertEqual(diagnostics, [])
        for chord in TerminalKeys.naturalEditing {
            let found = try XCTUnwrap(trigger(config, TerminalKeys.textAction(chord.bytes)), chord.trigger)
            let expected = expectedTrigger(chord.trigger)
            XCTAssertEqual(found.key, expected.key, chord.trigger)
            XCTAssertEqual(found.mods, expected.mods, chord.trigger)
        }
    }

    /// Which chords Ghostty 1.3.1 already had: Option+arrows and the Command
    /// chords, with the same bytes; not Option+Backspace / Option+Delete.
    func testGhosttysOwnDefaultsAreAsRecorded() throws {
        let (config, diagnostics) = try ghosttyConfig("")
        defer { ghostty_config_free(config) }
        XCTAssertEqual(diagnostics, [])
        let defaults: [String: String] = [
            "alt+arrow_left": "esc:b", "alt+arrow_right": "esc:f",
            "super+arrow_left": "text:\\x01", "super+arrow_right": "text:\\x05", "super+backspace": "text:\\x15",
        ]
        for chord in TerminalKeys.naturalEditing {
            if let action = defaults[chord.trigger] {
                XCTAssertTrue(chord.ghosttyDefault, chord.trigger)
                let found = try XCTUnwrap(trigger(config, action), chord.trigger)
                XCTAssertEqual(found.key, expectedTrigger(chord.trigger).key, chord.trigger)
                XCTAssertEqual(found.mods, expectedTrigger(chord.trigger).mods, chord.trigger)
            } else {
                XCTAssertFalse(chord.ghosttyDefault, chord.trigger)
                XCTAssertNil(trigger(config, TerminalKeys.textAction(chord.bytes)), chord.trigger)
            }
        }
        XCTAssertNil(trigger(config, "esc:d"))
    }

    func testAnAbsurdLineHeightIsClampedNotATrap() {
        XCTAssertEqual(Appearance(lineHeight: 1e300).cellHeightAdjustment, "300%")
        XCTAssertEqual(Appearance(lineHeight: 0.01).cellHeightAdjustment, "-50%")
        XCTAssertEqual(Appearance(lineHeight: 1.1).cellHeightAdjustment, "10%")
        XCTAssertNil(Appearance(lineHeight: 1).cellHeightAdjustment)
    }

    func testShellsGetABoundedScrollbackAndRaumsCopyOnSelect() {
        let config = Appearance().makeController().renderedConfig
        XCTAssertTrue(config.contains("scrollback-limit = \(TerminalScrollback.limitBytes)"))
        XCTAssertEqual(TerminalScrollback.limitBytes, 33_554_432, "32 MiB until a seed needs more")
        let deep = Appearance().makeController(scrollbackLimit: ScrollbackTiers.deepest).renderedConfig
        XCTAssertTrue(deep.contains("scrollback-limit = 335544320"))
        XCTAssertTrue(config.contains("copy-on-select = false"))
    }

    // MARK: Search

    func testSearchDirections() {
        XCTAssertEqual(SearchStep(direction: 0), .start)
        XCTAssertEqual(SearchStep(direction: 1), .older)
        XCTAssertEqual(SearchStep(direction: -1), .newer)
        XCTAssertEqual(SearchStep(direction: 7), .older)
        XCTAssertEqual(SearchStep(direction: -3), .newer)
    }

    func testSteppingFollowsGhosttysSelectionRules() {
        var state = SearchState(query: "err", total: 3)
        XCTAssertEqual(state.index, -1, "nothing selected until navigated")
        XCTAssertEqual(state.step(.start), .navigate(.next))
        XCTAssertEqual(state.index, 0, "the newest match")
        XCTAssertEqual(state.step(.older), .navigate(.next))
        XCTAssertEqual(state.step(.older), .navigate(.next))
        XCTAssertEqual(state.index, 2)
        XCTAssertEqual(state.step(.older), .wrap(.next), "past the oldest: Ghostty restarts, next takes the newest")
        XCTAssertEqual(state.index, 0)
        XCTAssertEqual(state.step(.newer), .wrap(.previous), "past the newest: previous takes the oldest")
        XCTAssertEqual(state.index, 2)
        XCTAssertEqual(state.step(.newer), .navigate(.previous))
        XCTAssertEqual(state.step(.newer), .navigate(.previous))
        XCTAssertEqual(state.index, 0)

        var fresh = SearchState(query: "err", total: 3)
        XCTAssertEqual(fresh.step(.newer), .navigate(.previous))
        XCTAssertEqual(fresh.index, 2, "previous with nothing selected takes the oldest")

        var one = SearchState(query: "err", total: 1)
        XCTAssertEqual(one.step(.start), .navigate(.next))
        XCTAssertNil(one.step(.older), "the only match stays selected")
        XCTAssertNil(one.step(.newer))
        XCTAssertEqual(one.index, 0)

        var none = SearchState(query: "zzz", total: 0)
        XCTAssertNil(none.step(.start))
        XCTAssertNil(none.step(.older))
        XCTAssertEqual(none.index, -1)
        XCTAssertEqual(SearchMove.wrap(.previous).navigation, .previous)
        XCTAssertEqual(SearchNavigation.next.action, "navigate_search:next")
        XCTAssertEqual(SearchNavigation.previous.action, "navigate_search:previous")
    }

    /// The terminal's text could not be read (the package's handle moved):
    /// no count, but Ghostty still highlights and steps.
    func testAnUncountedSearchStillSteps() {
        var state = SearchState(query: "x", total: nil)
        XCTAssertFalse(state.counted)
        XCTAssertEqual(state.step(.start), .navigate(.next))
        XCTAssertEqual(state.step(.older), .navigate(.next))
        XCTAssertEqual(state.step(.older), .navigate(.next))
        XCTAssertEqual(state.step(.newer), .navigate(.previous))
        XCTAssertEqual(state.total, 0)
        XCTAssertEqual(state.index, -1, "nothing to report")
        state.recount(7)
        XCTAssertEqual(state.total, 0)
        XCTAssertTrue(SearchState(query: "x", total: 0).counted)
    }

    func testRecountKeepsTheSelectedMatch() {
        var state = SearchState(query: "x", total: 3)
        _ = state.step(.start)
        _ = state.step(.older) // index 1 of 3
        state.recount(5) // two new matches below
        XCTAssertEqual(state.total, 5)
        XCTAssertEqual(state.index, 3)
        state.recount(2) // scrollback trimmed / cleared
        XCTAssertEqual(state.index, 1)
        state.recount(0)
        XCTAssertEqual(state.index, -1)
        XCTAssertEqual(state.total, 0)
        state.recount(4)
        XCTAssertEqual(state.index, -1, "nothing selected stays so")
        XCTAssertEqual(state.total, 4)
    }

    func testMatchesAreCountedAsGhosttyFindsThem() {
        XCTAssertEqual(SearchMatcher.count(of: "error", in: "Error: x\nan ERROR\nerrors"), 3, "ASCII case-insensitive")
        XCTAssertEqual(SearchMatcher.count(of: "Ä", in: "ä Ä"), 1, "non-ASCII as it is")
        XCTAssertEqual(SearchMatcher.count(of: "aa", in: "aaaa"), 2, "no overlaps")
        XCTAssertEqual(SearchMatcher.count(of: "a\nb", in: "a\nb"), 1)
        XCTAssertEqual(SearchMatcher.count(of: "ab", in: "a\nb"), 0, "rows are not joined")
        XCTAssertEqual(SearchMatcher.count(of: "", in: "abc"), 0)
        XCTAssertEqual(SearchMatcher.count(of: "abcd", in: "abc"), 0)
        XCTAssertEqual(SearchMatcher.count(of: "日本", in: "日本語 日本"), 2)
    }

    // MARK: Actions, scroll state, copy, links

    func testActionsMapToGhosttyBindings() {
        XCTAssertEqual(Set(TerminalAction.allCases.map(\.rawValue)),
                       ["copy", "paste", "select-all", "clear", "scroll-to-bottom", "scroll-to-top"])
        XCTAssertEqual(TerminalAction.copy.bindingAction, "copy_to_clipboard")
        XCTAssertEqual(TerminalAction.paste.bindingAction, "paste_from_clipboard")
        XCTAssertEqual(TerminalAction.selectAll.bindingAction, "select_all")
        XCTAssertEqual(TerminalAction.clear.bindingAction, "clear_screen")
        XCTAssertEqual(TerminalAction.scrollToBottom.bindingAction, "scroll_to_bottom")
        XCTAssertEqual(TerminalAction.scrollToTop.bindingAction, "scroll_to_top")
        XCTAssertNil(TerminalAction(rawValue: "explode"))
    }

    func testScrollStateIsReportedOnlyOnChange() {
        var state = ScrollState()
        XCTAssertNil(state.update(total: 40, offset: 0, length: 40), "at the bottom from the start")
        XCTAssertNil(state.update(total: 400, offset: 360, length: 40), "content grew, still at the bottom")
        XCTAssertEqual(state.update(total: 400, offset: 300, length: 40), true)
        XCTAssertNil(state.update(total: 400, offset: 200, length: 40))
        XCTAssertEqual(state.update(total: 400, offset: 360, length: 40), false)
        XCTAssertNil(state.reset())
        _ = state.update(total: 400, offset: 0, length: 40)
        XCTAssertEqual(state.reset(), false)
        XCTAssertFalse(state.scrolledUp)
    }

    func testBlankSelectionsAreNotCopied() {
        XCTAssertTrue(CopyOnSelect.shouldCopy("ls -la"))
        XCTAssertFalse(CopyOnSelect.shouldCopy("   \n\t "))
        XCTAssertFalse(CopyOnSelect.shouldCopy(""))
        XCTAssertFalse(CopyOnSelect.shouldCopy(nil))
    }

    func testTheLinkUnderAColumn() {
        let line = "see https://example.com/a?b=c, then (http://x.io/p)."
        XCTAssertNil(TerminalLinks.link(in: line, column: 0))
        XCTAssertEqual(TerminalLinks.link(in: line, column: 4), "https://example.com/a?b=c")
        XCTAssertEqual(TerminalLinks.link(in: line, column: 28), "https://example.com/a?b=c")
        XCTAssertNil(TerminalLinks.link(in: line, column: 29), "the comma is not part of it")
        XCTAssertEqual(TerminalLinks.link(in: line, column: 40), "http://x.io/p")
        XCTAssertNil(TerminalLinks.link(in: line, column: 200))
        // Wide characters take two cells.
        let wide = "日本 https://a.io"
        XCTAssertEqual(TerminalLinks.utf16Offset(ofColumn: 5, in: wide), 3)
        XCTAssertEqual(TerminalLinks.link(in: wide, column: 5), "https://a.io")
        XCTAssertNil(TerminalLinks.link(in: wide, column: 4))
        XCTAssertNil(TerminalLinks.link(in: "ftp://host/file", column: 2))
    }

    // MARK: Keyboard hand-off (`blur` / `focus`)

    func testBlurKeepsKeysWithTheWebUntilFocusOrAPress() {
        var handoff = KeyboardHandoff()
        XCTAssertTrue(handoff.keyGoesToTerminal(responderIsGridTerminal: true))
        XCTAssertFalse(handoff.keyGoesToTerminal(responderIsGridTerminal: false))
        handoff.blur(pane: "p", session: "s1")
        XCTAssertFalse(handoff.keyGoesToTerminal(responderIsGridTerminal: true), "handed to the webview")
        // A snapshot whose focus is still on that terminal does not pull the
        // keyboard back.
        XCTAssertFalse(handoff.focusChanged(pane: "p", session: "s1"))
        XCTAssertTrue(handoff.blurred)
        // `focus` only for the focused, shown pane in the key window.
        XCTAssertFalse(handoff.focus(paneIsFocused: false, displayed: true, windowIsKey: true))
        XCTAssertFalse(handoff.focus(paneIsFocused: true, displayed: false, windowIsKey: true))
        XCTAssertFalse(handoff.focus(paneIsFocused: true, displayed: true, windowIsKey: false))
        XCTAssertTrue(handoff.blurred, "a refused focus changes nothing")
        XCTAssertTrue(handoff.focus(paneIsFocused: true, displayed: true, windowIsKey: true))
        XCTAssertFalse(handoff.blurred)
        XCTAssertTrue(handoff.keyGoesToTerminal(responderIsGridTerminal: true))
    }

    func testAPressOrAnotherTerminalEndsTheBlur() {
        var handoff = KeyboardHandoff()
        handoff.blur(pane: "p", session: "s1")
        handoff.pointerDown()
        XCTAssertFalse(handoff.blurred)
        XCTAssertTrue(handoff.focusChanged(pane: "p", session: "s1"))
        handoff.blur(pane: "p", session: "s1")
        XCTAssertTrue(handoff.focusChanged(pane: "q", session: "s9"), "focus moved to another pane")
        XCTAssertFalse(handoff.blurred)
        // Another tab of the same pane (Cmd+T, Cmd+W): its terminal takes
        // the keyboard; the hand-off was the old tab's.
        handoff.blur(pane: "p", session: "s1")
        XCTAssertTrue(handoff.focusChanged(pane: "p", session: "s2"))
        XCTAssertFalse(handoff.blurred)
        // The terminal that gave it up is torn down.
        handoff.blur(pane: "p", session: "s1")
        handoff.terminalGone("s2")
        XCTAssertTrue(handoff.blurred, "another terminal's teardown changes nothing")
        handoff.terminalGone("s1")
        XCTAssertFalse(handoff.blurred)
    }

    // MARK: Drag shrink from the snapshot

    func testTheDragShrinkComesFromTheSnapshot() throws {
        XCTAssertEqual(PaneMotion.standard.shrinkScale, 0.965, accuracy: 1e-9, "no motion object: styles.css")
        func motion(_ json: String) throws -> PaneMotion {
            PaneMotion(spec: try JSONDecoder().decode(GridMotionSpec.self, from: Data(json.utf8)))
        }
        let sent = try motion(#"{"move":{"durationMs":240,"easing":[0.32,0.72,0,1]},"dragShrink":{"durationMs":240,"easing":[0.32,0.72,0,1],"scale":0.95}}"#)
        XCTAssertEqual(sent.shrinkScale, 0.95, accuracy: 1e-9)
        let unscaled = try motion(#"{"dragShrink":{"durationMs":240,"easing":[0.32,0.72,0,1]}}"#)
        XCTAssertEqual(unscaled.shrinkScale, 0.965, accuracy: 1e-9)
        // Reduced motion: `motion` is `{}`, the web does not shrink.
        XCTAssertEqual(try motion("{}").shrinkScale, 1)

        let pane = GridPaneView(model: GridPane(id: "p", rect: LayoutRect(x: 0, y: 0, w: 10000, h: 10000)))
        var theme = GridThemeSpec()
        theme.motion = try JSONDecoder().decode(GridMotionSpec.self, from: Data("{}".utf8))
        let font = NSFont.systemFont(ofSize: 11)
        pane.configure(model: pane.model, chrome: PaneChrome(focused: false, anyFocused: false, maximized: false),
                       palette: GridPalette(theme), font: font)
        pane.setShrunk(true, timing: nil)
        XCTAssertEqual(pane.dragScale, 1, "a shrunk pane keeps its size under reduced motion")
    }

    // MARK: Chrome fades from the snapshot

    func testChromeFadesComeFromTheSnapshot() throws {
        func motion(_ json: String) throws -> PaneMotion {
            PaneMotion(spec: try JSONDecoder().decode(GridMotionSpec.self, from: Data(json.utf8)))
        }
        // No `motion` object: `styles.css`'s.
        let standard = PaneMotion.standard
        XCTAssertEqual(standard.border, MotionTiming(duration: 0.18, curve: PaneMotion.easeOut))
        XCTAssertEqual(standard.shadow, MotionTiming(duration: 0.24, curve: PaneMotion.cssEaseCurve))
        XCTAssertEqual(standard.dim, MotionTiming(duration: 0.18, curve: PaneMotion.easeOut))
        XCTAssertEqual(standard.controls, MotionTiming(duration: 0.15, curve: PaneMotion.easeOut))
        // Sent: the snapshot's; left out of a present object: `styles.css`'s.
        let sent = try motion(#"""
        {"move":{"durationMs":240,"easing":[0.32,0.72,0,1]},
         "border":{"durationMs":90,"easing":[0,0,1,1]},
         "dim":{"durationMs":300,"easing":[0.4,0,0.2,1]},
         "controls":{"durationMs":60,"easing":[0,0,0.58,1]}}
        """#)
        XCTAssertEqual(sent.border, MotionTiming(duration: 0.09, curve: CubicBezier(0, 0, 1, 1)))
        XCTAssertEqual(sent.dim, MotionTiming(duration: 0.3, curve: CubicBezier(0.4, 0, 0.2, 1)))
        XCTAssertEqual(sent.controls.duration, 0.06, accuracy: 1e-9)
        XCTAssertEqual(sent.shadow, PaneMotion.shadowTiming, "absent key: the CSS default")
        // Reduced motion: `motion` is `{}`, no fade runs.
        let reduced = try motion("{}")
        for timing in [reduced.border, reduced.shadow, reduced.dim, reduced.controls] {
            XCTAssertEqual(timing.duration, 0)
        }
        // The flat keys at 0 (`--pane-move: 0`) still them too.
        let still = PaneMotion(ease: CubicBezier(PaneMotion.defaultEase), move: 0, zoom: 0)
        XCTAssertEqual(still.border.duration, 0)
        XCTAssertEqual(still.controls.duration, 0)
    }

    func testTheSurfaceFieldIsReadByReflection() {
        final class StandIn {
            private var surface: UnsafeMutableRawPointer?
            init(_ pointer: UnsafeMutableRawPointer?) { surface = pointer }
        }
        let pointer = UnsafeMutableRawPointer(bitPattern: 0x1234)
        XCTAssertEqual(GhosttyText.reflectedPointer(in: StandIn(pointer), label: "surface"), pointer)
        XCTAssertNil(GhosttyText.reflectedPointer(in: StandIn(nil), label: "surface"))
        XCTAssertNil(GhosttyText.reflectedPointer(in: StandIn(pointer), label: "other"))
    }
}
