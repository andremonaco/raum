import AppKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// Native terminals follow raum's theme, not Ghostty's: no bundled theme in
/// the configuration, nothing that changes with the OS appearance, the web
/// terminal's weight and line height, and theme switches that reach the
/// terminals already open.
@MainActor
final class TerminalThemeTests: XCTestCase {
    private let raum = Appearance(
        fontSize: 13, background: "#101012", foreground: "#e1e1e6", cursor: "#c0c0c8",
        palette: ["#000001", nil, "#ff0002"], cursorText: "#202022",
        selectionBackground: "#303034", selectionForeground: "#f0f0f4", boldIsBright: true, lineHeight: 1.1
    )

    /// The last value of `key` in a Ghostty configuration (Ghostty uses the
    /// last of a repeated key).
    private func last(_ key: String, in config: String) -> String? {
        config.split(separator: "\n")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { $0.hasPrefix("\(key) =") || $0.hasPrefix("\(key)=") }
            .last
            .map { String($0.split(separator: "=", maxSplits: 1)[1]).trimmingCharacters(in: .whitespaces) }
    }

    func testRaumsColorsAreTheOnlyColors() throws {
        let controller = raum.makeController()
        let config = controller.renderedConfig
        XCTAssertNil(controller.lastConfigurationIssue, "Ghostty accepted every line")
        XCTAssertEqual(last("background", in: config), "#101012")
        XCTAssertEqual(last("foreground", in: config), "#e1e1e6")
        XCTAssertEqual(last("cursor-color", in: config), "#c0c0c8")
        XCTAssertEqual(last("cursor-text", in: config), "#202022")
        XCTAssertEqual(last("selection-background", in: config), "#303034")
        XCTAssertEqual(last("selection-foreground", in: config), "#f0f0f4")
        // Palette per index: present slots apply, a hole keeps the default.
        XCTAssertTrue(config.contains("palette = 0=#000001"))
        XCTAssertTrue(config.contains("palette = 2=#ff0002"))
        XCTAssertFalse(config.contains("palette = 1="))
        // No line of the package's default theme (Afterglow / Alabaster).
        for bundled in ["F7F7F7", "212121", "D0D0D0", "AC4142", "7E8E50", "AA3731", "448C27", "007ACC"] {
            XCTAssertFalse(config.uppercased().contains(bundled), "bundled theme color \(bundled)")
        }
    }

    func testTheConfigurationDoesNotFollowTheOSAppearance() {
        let controller = raum.makeController()
        let before = controller.renderedConfig
        controller.setColorScheme(.dark)
        XCTAssertEqual(controller.renderedConfig, before)
        controller.setColorScheme(.light)
        XCTAssertEqual(controller.renderedConfig, before)
        XCTAssertEqual(last("background", in: controller.renderedConfig), "#101012")
    }

    func testTextWeightLineHeightAndBold() {
        let config = raum.makeController().renderedConfig
        XCTAssertEqual(last("font-thicken", in: config), "true", "the web terminal's text weight")
        XCTAssertNil(last("font-thicken-strength", in: config), "Ghostty's default strength")
        // A `lineHeight` of 1.1 multiplies the cell height; Ghostty adds 10 %.
        XCTAssertEqual(last("adjust-cell-height", in: config), "10%")
        XCTAssertEqual(last("bold-color", in: config), "bright", "bold in the bright colors")
        XCTAssertEqual(last("font-size", in: config), "13")
        // Not sent: raum's defaults.
        let defaults = Appearance()
        XCTAssertEqual(defaults.cellHeightAdjustment, "10%")
        XCTAssertNil(Appearance(lineHeight: 1).cellHeightAdjustment)
        XCTAssertEqual(Appearance(lineHeight: 1.25).cellHeightAdjustment, "25%")
        let plain = Appearance(boldIsBright: false).makeController().renderedConfig
        XCTAssertNil(last("bold-color", in: plain))
    }

    func testAThemeSwitchReachesTheTerminalsAlreadyOpen() throws {
        let host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        let grid = GridView(emit: { _ in })
        host.addSubview(grid)
        gridSessions.setFactory { _ in InMemoryTerminalSession(write: { _ in }, resize: { _ in }) }
        defer {
            grid.tearDown()
            gridSessions.setFactory(nil)
            gridSessions.removeAll()
        }
        func snapshot(_ background: String) -> GridSnapshot {
            var theme = GridThemeSpec()
            theme.terminal = Appearance(background: background)
            return GridSnapshot(
                bounds: CSSRect(x: 0, y: 100, width: 800, height: 600),
                panes: [GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 10000, h: 10000), kind: "codex",
                                 activeTabId: "t", tabs: [GridTab(id: "t", sessionId: "s", nativeBody: true)])],
                theme: theme)
        }
        grid.apply(snapshot("#111111"))
        let terminal = try XCTUnwrap(grid.terminal(for: "s"), "a terminal is open")
        XCTAssertEqual(last("background", in: try XCTUnwrap(grid.terminalConfigText)), "#111111")
        grid.apply(snapshot("#222222"))
        XCTAssertEqual(last("background", in: try XCTUnwrap(grid.terminalConfigText)), "#222222")
        XCTAssertTrue(grid.terminal(for: "s") === terminal, "the same terminal, re-themed")
        XCTAssertEqual(grid.terminalAppearanceUpdates, 1)
        // An unchanged appearance is not re-applied; a changed one is.
        grid.apply(snapshot("#222222"))
        XCTAssertEqual(grid.terminalAppearanceUpdates, 1)
        grid.apply(snapshot("#333333"))
        XCTAssertEqual(grid.terminalAppearanceUpdates, 2)
        XCTAssertEqual(last("background", in: try XCTUnwrap(grid.terminalConfigText)), "#333333")
        XCTAssertTrue(grid.terminal(for: "s") === terminal)
    }
}
