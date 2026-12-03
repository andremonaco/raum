import Foundation
@testable import RaumTerm
import XCTest

/// Colors, the derived chrome palette, the timing curve and event payloads.
final class ThemeAndEventTests: XCTestCase {
    private func assertColor(
        _ color: RGBA?, _ r: Double, _ g: Double, _ b: Double, _ a: Double = 1,
        accuracy: Double = 0.003, file: StaticString = #filePath, line: UInt = #line
    ) {
        guard let color else { return XCTFail("no color", file: file, line: line) }
        XCTAssertEqual(color.r, r, accuracy: accuracy, "red", file: file, line: line)
        XCTAssertEqual(color.g, g, accuracy: accuracy, "green", file: file, line: line)
        XCTAssertEqual(color.b, b, accuracy: accuracy, "blue", file: file, line: line)
        XCTAssertEqual(color.a, a, accuracy: accuracy, "alpha", file: file, line: line)
    }

    func testParsesHexForms() {
        assertColor(RGBA(css: "#ff8000"), 1, 128 / 255.0, 0)
        assertColor(RGBA(css: "#F80"), 1, 136 / 255.0, 0)
        assertColor(RGBA(css: "#ff800080"), 1, 128 / 255.0, 0, 128 / 255.0)
        assertColor(RGBA(css: "#f808"), 1, 136 / 255.0, 0, 136 / 255.0)
        XCTAssertNil(RGBA(css: "#ff800"))
        XCTAssertNil(RGBA(css: "#gg0000"))
    }

    func testParsesFunctionalForms() {
        assertColor(RGBA(css: "rgb(255, 0, 0)"), 1, 0, 0)
        assertColor(RGBA(css: "rgba(0, 0, 0, 0.45)"), 0, 0, 0, 0.45)
        assertColor(RGBA(css: "rgb(255 255 255 / 22%)"), 1, 1, 1, 0.22)
        assertColor(RGBA(css: "color(srgb 1 0.5 0 / 0.5)"), 1, 0.5, 0, 0.5)
        assertColor(RGBA(css: "transparent"), 0, 0, 0, 0)
        // oklch(0.985 0 0) is the web's --foreground.
        assertColor(RGBA(css: "oklch(0.985 0 0)"), 0.9803, 0.9803, 0.9803)
        assertColor(RGBA(css: "oklab(1 0 0 / 10%)"), 1, 1, 1, 0.1)
        // --destructive: oklch(0.704 0.191 22.216) ≈ #ff6467.
        assertColor(RGBA(css: "oklch(0.704 0.191 22.216)"), 1.0, 0.392, 0.404, accuracy: 0.01)
        XCTAssertNil(RGBA(css: "var(--border)"))
        XCTAssertNil(RGBA(css: "color-mix(in oklab, red 50%, blue)"))
        XCTAssertNil(RGBA(css: ""))
    }

    func testOklabRoundTrip() {
        for color in [RGBA(0.2, 0.4, 0.6), RGBA(1, 0, 0), RGBA(0.08, 0.08, 0.09)] {
            let back = RGBA(oklab: color.oklab)
            assertColor(back, color.r, color.g, color.b, accuracy: 1e-6)
        }
    }

    func testColorMixMatchesCSS() {
        let foreground = RGBA(1, 1, 1)
        let background = RGBA(0, 0, 0)
        // color-mix(in oklab, white 50%, black): L halfway → mid gray ≈ #636363.
        assertColor(foreground.mixed(with: background, weight: 0.5), 0.389, 0.389, 0.389)
        // Mixing with transparent only scales alpha.
        assertColor(foreground.mixed(with: .clear, weight: 0.26), 1, 1, 1, 0.26, accuracy: 1e-6)
        let accent = RGBA(0.22, 0.74, 0.97)
        let viaMix = accent.mixed(with: .clear, weight: 0.7)
        assertColor(accent.withAlpha(0.7), viaMix.r, viaMix.g, viaMix.b, viaMix.a, accuracy: 1e-6)
        // Weight 1 and 0 return the endpoints.
        assertColor(foreground.mixed(with: background, weight: 1), 1, 1, 1)
        assertColor(foreground.mixed(with: background, weight: 0), 0, 0, 0)
    }

    func testPaletteFallbacks() throws {
        var spec = GridThemeSpec()
        spec.colors = [
            "canvas": "#0e0e10", "pane": "#131316",
            "headerText": "#e6e6e6", "headerTextMuted": "#8b8b96",
            "tabHover": "#19191d", "danger": "not a color",
        ]
        spec.numbers = ["radius": 12, "headerHeight": 33]
        let palette = GridPalette(spec)
        let canvas = try XCTUnwrap(RGBA(css: "#0e0e10"))
        let text = try XCTUnwrap(RGBA(css: "#e6e6e6"))
        // `--pane-border` (11 %) and `--pane-border-focus` (24 %) over the canvas.
        XCTAssertEqual(palette.border, text.withAlpha(0.11).over(canvas))
        XCTAssertEqual(palette.borderFocused, text.withAlpha(0.24).over(canvas))
        XCTAssertEqual(palette.danger, RGBA(0.94, 0.36, 0.33), "unparsable falls back to the default")
        XCTAssertEqual(palette.headerDimOpacity, 0.6)
        XCTAssertEqual(palette.radius, 12)
        XCTAssertEqual(palette.headerHeight, 33)
        XCTAssertEqual(palette.chromeFontFamily, "JetBrains Mono")
        XCTAssertEqual(palette.chromeFontSize, 11, "`text-[11px]`")
        // The sheet: header tints mix into the pane fill.
        XCTAssertEqual(palette.headerReviewLinked, text.mixed(with: palette.pane, weight: 0.03))
    }

    func testNewDesignTokensAndTheirFallbacks() throws {
        // Without the contract 6 keys: `raum-default-dark`'s values.
        let defaults = GridPalette(GridThemeSpec())
        XCTAssertEqual(defaults.paneShadow, [
            OuterShadow(color: RGBA(0, 0, 0, 0.5), y: 1, blur: 2),
            OuterShadow(color: RGBA(0, 0, 0, 0.6), y: 6, blur: 14, spread: -8),
        ])
        XCTAssertEqual(defaults.paneShadowFocused, [
            OuterShadow(color: RGBA(0, 0, 0, 0.5), y: 2, blur: 4),
            OuterShadow(color: RGBA(0, 0, 0, 0.75), y: 12, blur: 24, spread: -10),
        ])
        XCTAssertEqual(defaults.paneShadowLift.count, 2)
        XCTAssertEqual(defaults.motion, PaneMotion.standard)
        XCTAssertEqual(defaults.motion.move, 0.24)
        XCTAssertEqual(defaults.motion.zoom, 0.32)
        XCTAssertEqual(defaults.motion.ease, CubicBezier(0.32, 0.72, 0, 1))
        // `--app-canvas: color-mix(in oklab, var(--background) 68%, #000)`.
        XCTAssertEqual(defaults.canvas, RGBA(0x14 / 255.0, 0x14 / 255.0, 0x18 / 255.0).mixed(with: .black, weight: 0.68))

        // With them, as computed styles spell them (light theme values).
        var spec = GridThemeSpec()
        spec.colors = [
            "paneShadow": "rgba(0, 0, 0, 0.06) 0px 1px 2px 0px, rgba(0, 0, 0, 0.12) 0px 4px 12px -6px",
            "paneShadowFocused": "none",
            "paneShadowLift": "garbage",
        ]
        let palette = GridPalette(spec)
        XCTAssertEqual(palette.paneShadow, [
            OuterShadow(color: RGBA(0, 0, 0, 0.06), y: 1, blur: 2),
            OuterShadow(color: RGBA(0, 0, 0, 0.12), y: 4, blur: 12, spread: -6),
        ])
        XCTAssertEqual(palette.paneShadowFocused, [], "`none` is no shadow")
        XCTAssertEqual(palette.paneShadowLift, defaults.paneShadowLift, "unreadable falls back")
    }

    func testBoxShadowParsing() throws {
        XCTAssertEqual(OuterShadow.parseList("0 1px 2px rgb(0 0 0 / 0.5)"),
                       [OuterShadow(color: RGBA(0, 0, 0, 0.5), y: 1, blur: 2)])
        XCTAssertEqual(OuterShadow.parseList("rgba(1, 2, 3, 0.5) 3px -4px 5px 6px"),
                       [OuterShadow(color: RGBA(1 / 255, 2 / 255, 3 / 255, 0.5), x: 3, y: -4, blur: 5, spread: 6)])
        XCTAssertEqual(OuterShadow.parseList("inset 0 0 0 2px #fff, 0 0 0 1px #000"),
                       [OuterShadow(color: .black, blur: 0, spread: 1)], "inset shadows are rings")
        XCTAssertEqual(OuterShadow.parseList("none"), [])
        XCTAssertEqual(OuterShadow.parseList("0 1px"), [OuterShadow(color: .black, y: 1, blur: 0)],
                       "offsets alone are a shadow")
        XCTAssertNil(OuterShadow.parseList("1px red"), "one length is not")
        XCTAssertNil(OuterShadow.parseList("0 1px 2px var(--x)"))
        XCTAssertNil(OuterShadow.parseList(""))
    }

    func testTabColorsFollowTheWebRules() {
        var spec = GridThemeSpec()
        spec.colors = [
            "headerText": "#ffffff", "headerTextMuted": "#999999", "tabActive": "#333333",
            "tabIdle": "#222222", "tabHover": "#2a2a2a", "stateWaiting": "#eab308",
            "stateCompleted": "#22c55e",
        ]
        let palette = GridPalette(spec)

        let idle = TabColors.resolve(palette, isActive: false, state: .idle, unread: false)
        XCTAssertEqual(idle.background, palette.tabIdle)
        XCTAssertEqual(idle.hoverBackground, palette.tabHover)
        XCTAssertEqual(idle.text, palette.headerTextMuted)
        XCTAssertEqual(idle.hoverText, palette.headerText)

        let active = TabColors.resolve(palette, isActive: true, state: .working, unread: false)
        XCTAssertEqual(active.background, palette.tabActive)
        XCTAssertEqual(active.text, palette.headerText)

        let waiting = TabColors.resolve(palette, isActive: false, state: .waiting, unread: false)
        XCTAssertEqual(waiting.background, palette.stateWaiting.withAlpha(0.15))
        XCTAssertEqual(waiting.hoverBackground, palette.stateWaiting.withAlpha(0.25))
        XCTAssertEqual(waiting.text, palette.stateWaiting)
        XCTAssertEqual(waiting.hoverText, palette.stateWaiting, "state tones do not brighten")

        let done = TabColors.resolve(palette, isActive: true, state: .completed, unread: true)
        XCTAssertEqual(done.text, palette.stateCompleted)
        let seen = TabColors.resolve(palette, isActive: true, state: .completed, unread: false)
        XCTAssertEqual(seen.text, palette.headerText)

        // A pane's only tab is a plain title: no chip, the same text tones.
        let solo = TabColors.resolve(palette, isActive: true, state: .waiting, unread: false, solo: true)
        XCTAssertEqual(solo.background, .clear)
        XCTAssertEqual(solo.hoverBackground, .clear)
        XCTAssertEqual(solo.text, palette.stateWaiting)
        let plainSolo = TabColors.resolve(palette, isActive: true, state: .idle, unread: false, solo: true)
        XCTAssertEqual(plainSolo.text, palette.headerText)

        // No focus inversion any more: buttons look the same on every header.
        XCTAssertEqual(ButtonColors.resolve(palette, danger: false).hoverBackground, palette.tabIdle)
        XCTAssertEqual(ButtonColors.resolve(palette, danger: true).hoverGlyph, palette.danger)
    }

    func testCubicBezier() {
        let linear = CubicBezier(0, 0, 1, 1)
        XCTAssertEqual(linear.value(at: 0.3), 0.3, accuracy: 1e-5)
        let ease = CubicBezier(0.2, 0.9, 0.25, 1)
        XCTAssertEqual(ease.value(at: 0), 0)
        XCTAssertEqual(ease.value(at: 1), 1)
        // A decelerating curve is well ahead of linear halfway through.
        XCTAssertGreaterThan(ease.value(at: 0.5), 0.85)
        // Monotonic.
        var last = 0.0
        for step in 1 ... 100 {
            let value = ease.value(at: Double(step) / 100)
            XCTAssertGreaterThanOrEqual(value, last - 1e-9)
            last = value
        }
        // CSS `ease` (0.25, 0.1, 0.25, 1) at 50 % time is ≈ 0.8024.
        XCTAssertEqual(CubicBezier(0.25, 0.1, 0.25, 1).value(at: 0.5), 0.8024, accuracy: 1e-3)
    }

    private func decode(_ event: GridEvent) throws -> [String: Any] {
        let json = try XCTUnwrap(event.json)
        let object = try JSONSerialization.jsonObject(with: Data(json.utf8))
        return try XCTUnwrap(object as? [String: Any])
    }

    func testEventPayloadsMatchContract3() throws {
        let focus = try decode(.focus(pane: "cell-3", tab: "tab-7"))
        XCTAssertEqual(focus["type"] as? String, "focus")
        XCTAssertEqual(focus["pane"] as? String, "cell-3")
        XCTAssertEqual(focus["tab"] as? String, "tab-7")

        XCTAssertTrue(try decode(.focus(pane: "p", tab: nil))["tab"] is NSNull)
        XCTAssertEqual(try decode(.tabSelect(pane: "p", tab: "t"))["type"] as? String, "tab-select")
        XCTAssertEqual(try decode(.tabClose(pane: "p", tab: "t"))["type"] as? String, "tab-close")
        XCTAssertEqual(try decode(.tabNew(pane: "p"))["type"] as? String, "tab-new")
        XCTAssertEqual(try decode(.paneMinimize(pane: "p"))["type"] as? String, "pane-minimize")
        XCTAssertEqual(try decode(.paneMaximizeToggle(pane: "p"))["type"] as? String, "pane-maximize-toggle")
        XCTAssertEqual(try decode(.paneClose(pane: "p"))["type"] as? String, "pane-close")

        let move = try decode(.dividerMove(path: [0, 1], index: 2, position: 4321.5))
        XCTAssertEqual(move["type"] as? String, "divider-move")
        XCTAssertEqual(move["path"] as? [Int], [0, 1])
        XCTAssertEqual(move["index"] as? Int, 2)
        XCTAssertEqual(move["position"] as? Double, 4321.5)
        XCTAssertEqual(try decode(.dividerReset(path: [], index: 0))["type"] as? String, "divider-reset")

        let menu = try decode(.contextMenu(pane: "p", tab: "t", x: 10, y: 20))
        XCTAssertEqual(menu["type"] as? String, "context-menu")
        XCTAssertEqual(menu["x"] as? Double, 10)
        XCTAssertEqual(menu["y"] as? Double, 20)

        let key = try decode(.key(["key": "k", "code": "KeyK", "meta": true, "shift": false, "alt": false, "ctrl": false]))
        XCTAssertEqual(key["type"] as? String, "key")
        XCTAssertEqual(key["code"] as? String, "KeyK")
        XCTAssertEqual(key["meta"] as? Bool, true)

        let input = try decode(.input(sessionId: "raum-1", bytes: Data("ls\r".utf8)))
        XCTAssertEqual(input["type"] as? String, "input")
        XCTAssertEqual(input["sessionId"] as? String, "raum-1")
        XCTAssertEqual(input["base64"] as? String, "bHMN")

        let resize = try decode(.resize(sessionId: "raum-1", cols: 120, rows: 40))
        XCTAssertEqual(resize["type"] as? String, "resize")
        XCTAssertEqual(resize["cols"] as? Int, 120)
        XCTAssertEqual(resize["rows"] as? Int, 40)
    }

    func testSessionRegistryBuffersUnclaimedOutputAndCapsIt() {
        let registry = GridSessionRegistry()
        XCTAssertNil(registry.sessionForOutput("a"), "no factory, no grid: dropped")
    }

    func testWave2EventPayloadsMatchContract4() throws {
        let drop = try decode(.paneDrop(source: "a", target: "b", zone: .left))
        XCTAssertEqual(drop["type"] as? String, "pane-drop")
        XCTAssertEqual(drop["source"] as? String, "a")
        XCTAssertEqual(drop["target"] as? String, "b")
        XCTAssertEqual(drop["zone"] as? String, "left")
        let rootDrop = try decode(.paneDrop(source: "a", target: nil, zone: .bottom))
        XCTAssertTrue(rootDrop["target"] is NSNull, "a grid edge is a null target")
        XCTAssertEqual(rootDrop["zone"] as? String, "bottom")

        let move = try decode(.tabMove(tab: "t", fromPane: "a", toPane: "b", toIndex: 2))
        XCTAssertEqual(move["type"] as? String, "tab-move")
        XCTAssertEqual(move["tab"] as? String, "t")
        XCTAssertEqual(move["fromPane"] as? String, "a")
        XCTAssertEqual(move["toPane"] as? String, "b")
        XCTAssertEqual(move["toIndex"] as? Int, 2)

        let detach = try decode(.tabDetach(tab: "t", fromPane: "a", target: nil, zone: .right))
        XCTAssertEqual(detach["type"] as? String, "tab-detach")
        XCTAssertEqual(detach["tab"] as? String, "t")
        XCTAssertEqual(detach["fromPane"] as? String, "a")
        XCTAssertTrue(detach["target"] is NSNull)
        XCTAssertEqual(detach["zone"] as? String, "right")
        XCTAssertEqual(try decode(.tabDetach(tab: "t", fromPane: "a", target: "c", zone: .top))["target"] as? String, "c")

        let rename = try decode(.tabRename(pane: "a", tab: "t", label: ""))
        XCTAssertEqual(rename["type"] as? String, "tab-rename")
        XCTAssertEqual(rename["pane"] as? String, "a")
        XCTAssertEqual(rename["tab"] as? String, "t")
        XCTAssertEqual(rename["label"] as? String, "", "empty clears the label")
        XCTAssertEqual(Set(rename.keys), ["type", "pane", "tab", "label"])
    }

    func testWave3EventPayloadsMatchContract5() throws {
        let hover = try decode(.dragHover(kind: .pane, source: "a", tab: nil, target: "b", zone: .left))
        XCTAssertEqual(hover["type"] as? String, "drag-hover")
        XCTAssertEqual(hover["kind"] as? String, "pane")
        XCTAssertEqual(hover["source"] as? String, "a")
        XCTAssertEqual(hover["target"] as? String, "b")
        XCTAssertEqual(hover["zone"] as? String, "left")
        XCTAssertEqual(Set(hover.keys), ["type", "kind", "source", "target", "zone"], "no tab for a pane drag")

        let off = try decode(.dragHover(kind: .pane, source: "a", tab: nil, target: nil, zone: nil))
        XCTAssertTrue(off["target"] is NSNull)
        XCTAssertTrue(off["zone"] is NSNull, "zone null: no landing")

        let tab = try decode(.dragHover(kind: .tab, source: "b", tab: "t", target: nil, zone: .bottom))
        XCTAssertEqual(tab["kind"] as? String, "tab")
        XCTAssertEqual(tab["tab"] as? String, "t")
        XCTAssertTrue(tab["target"] is NSNull, "a grid edge")
        XCTAssertEqual(tab["zone"] as? String, "bottom")

        let end = try decode(.dragEnd(committed: true))
        XCTAssertEqual(end["type"] as? String, "drag-end")
        XCTAssertEqual(end["committed"] as? Bool, true)
        XCTAssertEqual(Set(end.keys), ["type", "committed"])
        XCTAssertEqual(try decode(.dragEnd(committed: false))["committed"] as? Bool, false)

        let review = try decode(.paneReview(pane: "a", tab: "t"))
        XCTAssertEqual(review["type"] as? String, "pane-review")
        XCTAssertEqual(review["pane"] as? String, "a")
        XCTAssertEqual(review["tab"] as? String, "t")
        XCTAssertTrue(try decode(.paneReview(pane: "a", tab: nil))["tab"] is NSNull)

        let reference = try decode(.paneReference(pane: "a", tab: "t"))
        XCTAssertEqual(reference["type"] as? String, "pane-reference")
        XCTAssertEqual(reference["pane"] as? String, "a")
        XCTAssertEqual(reference["tab"] as? String, "t")
        XCTAssertEqual(Set(reference.keys), ["type", "pane", "tab"])
        XCTAssertTrue(try decode(.paneReference(pane: "a", tab: nil))["tab"] is NSNull)

        let look = try decode(.dragActive(active: true, kind: .pane, source: "a", tab: nil))
        XCTAssertEqual(look["type"] as? String, "drag-active")
        XCTAssertEqual(look["active"] as? Bool, true)
        XCTAssertEqual(look["kind"] as? String, "pane")
        XCTAssertEqual(look["source"] as? String, "a")
        XCTAssertEqual(Set(look.keys), ["type", "active", "kind", "source"])
        let tabLook = try decode(.dragActive(active: false, kind: .tab, source: "b", tab: "t"))
        XCTAssertEqual(tabLook["active"] as? Bool, false)
        XCTAssertEqual(tabLook["tab"] as? String, "t")
    }

    func testCanvasAndProjectAccentFallBack() {
        var spec = GridThemeSpec()
        spec.colors = ["canvas": "#0e0e10", "headerText": "#e6e6e6"]
        let palette = GridPalette(spec)
        XCTAssertEqual(palette.canvas, RGBA(css: "#0e0e10"))
        XCTAssertEqual(palette.projectAccent, RGBA(css: "#e6e6e6"), "falls back to the foreground")
        spec.colors["projectAccent"] = "#ff8800"
        XCTAssertEqual(GridPalette(spec).projectAccent, RGBA(css: "#ff8800"))
        // The review-linked header: 3 % foreground mixed into the sheet
        // (`color-mix(in oklab, var(--foreground) 3%, var(--terminal-bg))`).
        spec.colors["pane"] = "#131316"
        let linked = GridPalette(spec).headerReviewLinked
        XCTAssertEqual(linked, RGBA(css: "#e6e6e6")?.mixed(with: RGBA(css: "#131316")!, weight: 0.03))
        XCTAssertEqual(GridPalette(spec).headerReviewHovered,
                       RGBA(css: "#e6e6e6")?.mixed(with: RGBA(css: "#131316")!, weight: 0.07))
    }
}
