@testable import RaumTerm
import XCTest

/// Contract 1: the snapshot decodes leniently — unknown keys ignored, missing
/// optionals defaulted, malformed entries dropped instead of failing it all.
final class SnapshotDecodingTests: XCTestCase {
    private let full = """
    {
      "bounds": { "x": 320, "y": 76, "width": 2190, "height": 1228 },
      "gap": 6,
      "maximized": null,
      "focused": "cell-3",
      "animate": { "durationMs": 160, "easing": [0.2, 0.8, 0.2, 1] },
      "panes": [
        {
          "id": "cell-3",
          "rect": { "x": 0, "y": 0, "w": 5000, "h": 10000 },
          "kind": "claude-code",
          "visible": true,
          "activeTabId": "tab-7",
          "tabs": [
            {
              "id": "tab-7",
              "sessionId": "raum-claude-1",
              "label": "Working status check",
              "state": "working",
              "unread": false,
              "nativeBody": true
            }
          ]
        },
        {
          "id": "cell-4",
          "rect": { "x": 5000, "y": 0, "w": 5000, "h": 10000 },
          "kind": "shell",
          "visible": true,
          "activeTabId": "tab-8",
          "tabs": [
            { "id": "tab-8", "sessionId": null, "label": "zsh", "state": "idle",
              "unread": false, "nativeBody": false }
          ]
        }
      ],
      "dividers": [
        {
          "id": "0/1",
          "orientation": "vertical",
          "rect": { "x": 4970, "y": 0, "w": 60, "h": 10000 },
          "path": [0],
          "index": 0
        }
      ],
      "theme": {
        "canvas": "#0e0e10",
        "pane": "#131316",
        "border": "#26262b",
        "borderFocused": "#3a3a44",
        "headerText": "#e6e6e6",
        "headerTextMuted": "#8b8b96",
        "tabActive": "#1e1e23",
        "tabHover": "#19191d",
        "accent": "#7aa2f7",
        "stateWaiting": "#eab308",
        "stateCompleted": "#22c55e",
        "radius": 12,
        "headerHeight": 33,
        "chromeFontFamily": "JetBrains Mono",
        "chromeFontSize": 10,
        "terminal": {
          "fontSize": 13, "background": "#141418", "foreground": "#fafafa",
          "cursor": "#fafafa", "palette": ["#000000", "#ff0000"]
        }
      }
    }
    """

    func testDecodesTheFullContractExample() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode(full))
        XCTAssertEqual(snapshot.bounds, CSSRect(x: 320, y: 76, width: 2190, height: 1228))
        XCTAssertEqual(snapshot.gap, 6)
        XCTAssertNil(snapshot.maximized)
        XCTAssertEqual(snapshot.focused, "cell-3")
        XCTAssertEqual(snapshot.animate, GridAnimation(durationMs: 160, easing: [0.2, 0.8, 0.2, 1]))

        XCTAssertEqual(snapshot.panes.count, 2)
        let pane = snapshot.panes[0]
        XCTAssertEqual(pane.id, "cell-3")
        XCTAssertEqual(pane.rect, LayoutRect(x: 0, y: 0, w: 5000, h: 10000))
        XCTAssertEqual(pane.kind, "claude-code")
        XCTAssertTrue(pane.visible)
        XCTAssertEqual(pane.activeTab?.id, "tab-7")
        let tab = try XCTUnwrap(pane.tabs.first)
        XCTAssertEqual(tab.sessionId, "raum-claude-1")
        XCTAssertEqual(tab.label, "Working status check")
        XCTAssertEqual(tab.agentState, .working)
        XCTAssertFalse(tab.unread)
        XCTAssertTrue(tab.nativeBody)
        XCTAssertNil(snapshot.panes[1].tabs[0].sessionId, "null session id")
        XCTAssertFalse(snapshot.panes[1].tabs[0].nativeBody)

        let divider = try XCTUnwrap(snapshot.dividers.first)
        XCTAssertEqual(divider.id, "0/1")
        XCTAssertEqual(divider.orientation, .vertical)
        XCTAssertEqual(divider.rect, LayoutRect(x: 4970, y: 0, w: 60, h: 10000))
        XCTAssertEqual(divider.path, [0])
        XCTAssertEqual(divider.index, 0)

        XCTAssertEqual(snapshot.theme.colors["pane"], "#131316")
        XCTAssertEqual(snapshot.theme.numbers["radius"], 12)
        XCTAssertEqual(snapshot.theme.numbers["headerHeight"], 33)
        XCTAssertEqual(snapshot.theme.chromeFontFamily, "JetBrains Mono")
        XCTAssertEqual(snapshot.theme.terminal?.fontSize, 13)
        XCTAssertEqual(snapshot.theme.terminal?.palette, ["#000000", "#ff0000"])
    }

    func testIgnoresUnknownKeysEverywhere() throws {
        let json = """
        {
          "generation": 1, "somethingNew": { "deep": [1, 2, 3] },
          "bounds": { "x": 0, "y": 0, "width": 100, "height": 50, "dpr": 2 },
          "panes": [{
            "id": "a", "rect": { "x": 0, "y": 0, "w": 10000, "h": 10000, "z": 9 },
            "kind": "codex", "futureFlag": true,
            "tabs": [{ "id": "t", "label": "x", "badge": 3, "nativeBody": true }]
          }],
          "dividers": [{ "id": "d", "orientation": "horizontal", "rect": { "x": 0, "y": 4970, "w": 10000, "h": 60 },
                         "path": [], "index": 0, "leftLeafIds": ["a"] }],
          "theme": { "pane": "#101010", "glow": "#ff00ff", "headerTextFocused": "#141418",
                     "border": "#202020", "headerDimOpacity": 0.5,
                     "terminal": { "fontSize": 12, "ligatures": true } }
        }
        """
        let snapshot = try XCTUnwrap(GridSnapshot.decode(json))
        XCTAssertEqual(snapshot.panes.map(\.id), ["a"])
        XCTAssertEqual(snapshot.panes[0].tabs.map(\.id), ["t"])
        XCTAssertEqual(snapshot.dividers.first?.orientation, .horizontal)
        XCTAssertEqual(snapshot.theme.terminal?.fontSize, 12)
        XCTAssertEqual(GridPalette(snapshot.theme).headerDimOpacity, 0.5)
        XCTAssertEqual(GridPalette(snapshot.theme).border, RGBA(css: "#202020"))
        XCTAssertEqual(GridPalette(snapshot.theme).pane, RGBA(css: "#101010"))
    }

    func testDefaultsMissingOptionals() throws {
        let json = """
        { "panes": [{ "id": "a", "tabs": [{ "id": "t" }] }] }
        """
        let snapshot = try XCTUnwrap(GridSnapshot.decode(json))
        XCTAssertEqual(snapshot.bounds, CSSRect(x: 0, y: 0, width: 0, height: 0))
        XCTAssertEqual(snapshot.gap, 6)
        XCTAssertNil(snapshot.maximized)
        XCTAssertNil(snapshot.focused)
        XCTAssertNil(snapshot.animate)
        XCTAssertTrue(snapshot.dividers.isEmpty)
        XCTAssertNil(snapshot.theme.terminal)

        let pane = snapshot.panes[0]
        XCTAssertEqual(pane.rect, LayoutRect(x: 0, y: 0, w: 0, h: 0))
        XCTAssertEqual(pane.kind, "shell")
        XCTAssertTrue(pane.visible, "visible defaults to true")
        XCTAssertNil(pane.activeTabId)
        XCTAssertEqual(pane.activeTab?.id, "t", "falls back to the first tab")

        let tab = pane.tabs[0]
        XCTAssertNil(tab.sessionId)
        XCTAssertEqual(tab.label, "")
        XCTAssertEqual(tab.agentState, .idle)
        XCTAssertFalse(tab.unread)
        XCTAssertFalse(tab.nativeBody)
    }

    func testAnimationDefaultsAndMalformedEasing() throws {
        let missing = try XCTUnwrap(GridSnapshot.decode(#"{ "animate": {} }"#))
        XCTAssertEqual(missing.animate?.durationMs, 240, "`--pane-move`")
        XCTAssertEqual(GridAnimation.defaultEasing, [0.32, 0.72, 0, 1], "`--pane-ease`")
        XCTAssertEqual(missing.animate?.easing, GridAnimation.defaultEasing)

        let malformed = try XCTUnwrap(GridSnapshot.decode(#"{ "animate": { "durationMs": 200, "easing": [1, 2] } }"#))
        XCTAssertEqual(malformed.animate?.durationMs, 200)
        XCTAssertEqual(malformed.animate?.easing, GridAnimation.defaultEasing)

        let none = try XCTUnwrap(GridSnapshot.decode(#"{ "animate": null }"#))
        XCTAssertNil(none.animate)
    }

    func testDropsMalformedEntriesInsteadOfFailing() throws {
        let json = """
        {
          "panes": [
            { "rect": { "x": 0, "y": 0, "w": 1, "h": 1 } },
            "not a pane",
            { "id": "ok", "visible": "yes", "tabs": [{ "label": "no id" }, { "id": "t2", "unread": 1 }] }
          ],
          "dividers": [{ "orientation": "vertical" }, { "id": "d", "rect": { "x": 0, "y": 0, "w": 60, "h": 10000 } }],
          "gap": "wide"
        }
        """
        let snapshot = try XCTUnwrap(GridSnapshot.decode(json))
        XCTAssertEqual(snapshot.panes.map(\.id), ["ok"])
        XCTAssertTrue(snapshot.panes[0].visible, "a wrong type reads as missing")
        XCTAssertEqual(snapshot.panes[0].tabs.map(\.id), ["t2"])
        XCTAssertFalse(snapshot.panes[0].tabs[0].unread)
        XCTAssertEqual(snapshot.dividers.map(\.id), ["d"])
        XCTAssertEqual(snapshot.dividers[0].orientation, .vertical, "inferred from the hit area")
        XCTAssertEqual(snapshot.gap, 6)
    }

    func testARepeatedIdKeepsItsFirstPaneAndTab() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "panes": [
            { "id": "a", "kind": "codex",
              "tabs": [{ "id": "t", "label": "first" }, { "id": "u" }, { "id": "t", "label": "second" }] },
            { "id": "a", "kind": "shell" },
            { "id": "b" }
        ] }
        """))
        XCTAssertEqual(snapshot.panes.map(\.id), ["a", "b"])
        XCTAssertEqual(snapshot.panes[0].kind, "codex")
        XCTAssertEqual(snapshot.panes[0].tabs.map(\.id), ["t", "u"])
        XCTAssertEqual(snapshot.panes[0].tabs[0].label, "first")
    }

    func testUnknownStateReadsAsIdle() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode(
            #"{ "panes": [{ "id": "a", "tabs": [{ "id": "t", "state": "thinking" }] }] }"#))
        XCTAssertEqual(snapshot.panes[0].tabs[0].state, "thinking")
        XCTAssertEqual(snapshot.panes[0].tabs[0].agentState, .idle)
    }

    func testOrphanPanesAreOrdinaryPanes() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "focused": "orphan:raum-codex-9",
          "panes": [{ "id": "orphan:raum-codex-9", "rect": { "x": 0, "y": 0, "w": 10000, "h": 10000 },
                      "kind": "codex", "activeTabId": "orphan:raum-codex-9",
                      "tabs": [{ "id": "orphan:raum-codex-9", "sessionId": "raum-codex-9", "nativeBody": true }] }] }
        """))
        XCTAssertEqual(snapshot.panes.first?.id, "orphan:raum-codex-9")
        XCTAssertEqual(snapshot.effectiveFocused, "orphan:raum-codex-9")
        XCTAssertEqual(snapshot.panes.first?.activeTab?.sessionId, "raum-codex-9")
    }

    func testRejectsNonJSON() {
        XCTAssertNil(GridSnapshot.decode("not json"))
        XCTAssertNil(GridSnapshot.decode("[1, 2]"))
    }

    func testMaximizedAndFocusedOnlyCountForDrawnPanes() throws {
        let json = """
        { "maximized": "b", "focused": "a",
          "panes": [{ "id": "a" }, { "id": "b" }, { "id": "c", "visible": false }] }
        """
        let snapshot = try XCTUnwrap(GridSnapshot.decode(json))
        XCTAssertEqual(snapshot.effectiveMaximized, "b")
        XCTAssertFalse(snapshot.isShown(snapshot.panes[0]), "hidden behind the maximized pane")
        XCTAssertTrue(snapshot.isShown(snapshot.panes[1]))
        XCTAssertFalse(snapshot.isShown(snapshot.panes[2]))
        XCTAssertNil(snapshot.effectiveFocused, "the focused pane is not drawn")

        let stale = try XCTUnwrap(GridSnapshot.decode(
            #"{ "maximized": "gone", "panes": [{ "id": "a" }] }"#))
        XCTAssertNil(stale.effectiveMaximized, "a maximized id naming no pane is ignored")
        XCTAssertTrue(stale.isShown(stale.panes[0]))

        let hiddenMax = try XCTUnwrap(GridSnapshot.decode(
            #"{ "maximized": "a", "panes": [{ "id": "a", "visible": false }, { "id": "b" }] }"#))
        XCTAssertNil(hiddenMax.effectiveMaximized, "an invisible pane cannot be maximized")
        XCTAssertTrue(hiddenMax.isShown(hiddenMax.panes[1]))
    }

    // MARK: Contract 4

    func testDecodesTheWave2Fields() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "dropTargets": true,
          "panes": [
            { "id": "a", "draggable": true, "highlight": "file-drop",
              "tabs": [{ "id": "t1", "tooltip": "Fix the build\\nlast prompt", "renamable": true }] },
            { "id": "b", "highlight": "review-link", "tabs": [{ "id": "t2" }] }
          ] }
        """))
        XCTAssertTrue(snapshot.dropTargets)
        XCTAssertTrue(snapshot.panes[0].draggable)
        XCTAssertNil(snapshot.panes[0].highlight, "the web's old `file-drop` reads as none")
        XCTAssertEqual(snapshot.panes[1].highlight, .reviewLink)
        XCTAssertEqual(snapshot.panes[0].tabs[0].tooltip, "Fix the build\nlast prompt")
        XCTAssertTrue(snapshot.panes[0].tabs[0].renamable)
    }

    func testWave2FieldsDefaultToTheWave1Behaviour() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode(full))
        XCTAssertFalse(snapshot.dropTargets, "no drops unless asked")
        XCTAssertTrue(snapshot.panes.allSatisfy { !$0.draggable && $0.highlight == nil })
        XCTAssertTrue(snapshot.panes.flatMap(\.tabs).allSatisfy { $0.tooltip == nil && !$0.renamable })
    }

    func testWave2FieldsAreLenient() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "dropTargets": "yes",
          "panes": [{ "id": "a", "draggable": 1, "highlight": "sparkle",
                      "tabs": [{ "id": "t", "tooltip": "", "renamable": "true" },
                               { "id": "u", "tooltip": 42 }] }] }
        """))
        XCTAssertFalse(snapshot.dropTargets)
        XCTAssertFalse(snapshot.panes[0].draggable)
        XCTAssertNil(snapshot.panes[0].highlight, "an unknown highlight is none")
        XCTAssertNil(snapshot.panes[0].tabs[0].tooltip, "an empty tooltip is none")
        XCTAssertFalse(snapshot.panes[0].tabs[0].renamable)
        XCTAssertNil(snapshot.panes[0].tabs[1].tooltip)
    }

    // MARK: Contract 5

    func testDecodesTheWave3Fields() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "drag": { "source": "a", "landing": { "x": 5000, "y": 0, "w": 2500, "h": 10000 } },
          "panes": [{ "id": "a", "reviewable": true }, { "id": "b" }] }
        """))
        XCTAssertEqual(snapshot.drag, GridDragPreview(source: "a", landing: LayoutRect(x: 5000, y: 0, w: 2500, h: 10000)))
        XCTAssertTrue(snapshot.panes[0].reviewable)
        XCTAssertFalse(snapshot.panes[1].reviewable)
        let pane = try XCTUnwrap(GridSnapshot.decode(##"{ "drag": { "source": "a" } }"##))
        XCTAssertEqual(pane.drag, GridDragPreview(source: "a"), "a pane preview needs no landing")
    }

    func testWave3FieldsDefaultToTheWave2Behaviour() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode(full))
        XCTAssertNil(snapshot.drag, "the real layout")
        XCTAssertTrue(snapshot.panes.allSatisfy { !$0.reviewable })
    }

    func testWave3FieldsAreLenient() throws {
        for drag in [#"null"#, #""a""#, #"{}"#, #"{ "source": "" }"#, #"{ "source": 7 }"#] {
            let snapshot = try XCTUnwrap(GridSnapshot.decode(#"{ "drag": \#(drag), "panes": [{ "id": "a" }] }"#))
            XCTAssertNil(snapshot.drag, "\(drag) is no preview")
            XCTAssertEqual(snapshot.panes.count, 1, "and the rest still decodes")
        }
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "drag": { "source": "a", "landing": "left" }, "panes": [{ "id": "a", "reviewable": "yes" }] }
        """))
        XCTAssertEqual(snapshot.drag, GridDragPreview(source: "a"), "a malformed landing is none")
        XCTAssertFalse(snapshot.panes[0].reviewable)
    }

    func testDecodesTheWave4Fields() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "panes": [{ "id": "a", "entering": true }, { "id": "b" }, { "id": "c", "entering": "yes" }],
          "theme": { "paneShadow": "0 1px 2px rgb(0 0 0 / 0.5)" } }
        """))
        XCTAssertEqual(snapshot.panes.map(\.entering), [true, false, false], "optional, lenient")
        let palette = GridPalette(snapshot.theme)
        XCTAssertEqual(palette.paneShadow, [OuterShadow(color: RGBA(0, 0, 0, 0.5), y: 1, blur: 2)])
        XCTAssertEqual(palette.motion, PaneMotion.standard)
    }

    func testNativeSessionIdsAreTheNativeBodyTabsOnly() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "panes": [
            { "id": "a", "tabs": [{ "id": "1", "sessionId": "s1", "nativeBody": true },
                                  { "id": "2", "sessionId": "s2", "nativeBody": false },
                                  { "id": "3", "nativeBody": true }] },
            { "id": "b", "visible": false, "tabs": [{ "id": "4", "sessionId": "s4", "nativeBody": true }] }
        ] }
        """))
        XCTAssertEqual(snapshot.nativeSessionIds, ["s1", "s4"])
    }

    func testTerminalAppearanceIsLenient() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode(
            ##"{ "theme": { "terminal": { "fontSize": "big", "background": "#000000", "palette": "nope" } } }"##))
        let terminal = try XCTUnwrap(snapshot.theme.terminal)
        XCTAssertNil(terminal.fontSize)
        XCTAssertEqual(terminal.background, "#000000")
        XCTAssertNil(terminal.palette)
    }

    func testTerminalAppearanceKeysOfContract6() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode(##"""
        { "theme": { "terminal": {
            "palette": ["#000000", null, "#ff0000", 7],
            "cursorText": "#111111", "selectionBackground": "#222222", "selectionForeground": "#333333",
            "boldIsBright": false, "lineHeight": 1.1 } } }
        """##))
        let terminal = try XCTUnwrap(snapshot.theme.terminal)
        // A slot that is unset or not a color keeps the terminal's default;
        // the others still apply (the palette is no longer all or nothing).
        XCTAssertEqual(terminal.palette, ["#000000", nil, "#ff0000", nil])
        XCTAssertEqual(terminal.cursorText, "#111111")
        XCTAssertEqual(terminal.selectionBackground, "#222222")
        XCTAssertEqual(terminal.selectionForeground, "#333333")
        XCTAssertEqual(terminal.boldIsBright, false)
        XCTAssertEqual(terminal.cellHeightAdjustment, "10%", "a 1.1 line height")
        XCTAssertNil(Appearance(lineHeight: 1).cellHeightAdjustment)
        XCTAssertEqual(Appearance().cellHeightAdjustment, "10%", "1.1 when not sent")
    }
}
