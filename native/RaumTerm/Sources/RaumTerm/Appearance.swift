import Foundation
import GhosttyTerminal

/// What the web UI controls about a terminal's look, as JSON:
/// `{ "fontSize": 13, "background": "#rrggbb", "foreground": "#rrggbb",
///    "cursor": "#rrggbb", "palette": ["#rrggbb" or null, ... 16] }` — every
/// key optional. Contract 6 adds `cursorText`, `selectionBackground`,
/// `selectionForeground`, `boldIsBright` and `lineHeight`, and lets a
/// `palette` slot be `null` (that slot keeps the terminal's default). The
/// grid receives it as the snapshot's `theme.terminal`.
struct Appearance: Decodable, Equatable {
    var fontSize: Float?
    var background: String?
    var foreground: String?
    var cursor: String?
    /// The 16 ANSI colors by index; nil slots keep the default.
    var palette: [String?]?
    var cursorText: String?
    var selectionBackground: String?
    var selectionForeground: String?
    /// Bold text in the bright palette colors; on when not sent.
    var boldIsBright: Bool?
    /// A factor on the font's own line height (1 = the font's own);
    /// `defaultLineHeight` when not sent.
    var lineHeight: Double?

    /// raum's terminal line height.
    static let defaultLineHeight = 1.1

    init(
        fontSize: Float? = nil,
        background: String? = nil,
        foreground: String? = nil,
        cursor: String? = nil,
        palette: [String?]? = nil,
        cursorText: String? = nil,
        selectionBackground: String? = nil,
        selectionForeground: String? = nil,
        boldIsBright: Bool? = nil,
        lineHeight: Double? = nil
    ) {
        self.fontSize = fontSize
        self.background = background
        self.foreground = foreground
        self.cursor = cursor
        self.palette = palette
        self.cursorText = cursorText
        self.selectionBackground = selectionBackground
        self.selectionForeground = selectionForeground
        self.boldIsBright = boldIsBright
        self.lineHeight = lineHeight
    }

    /// Lenient: a key of the wrong type is treated as missing instead of
    /// failing the whole appearance (a palette slot of the wrong type, as
    /// `null`).
    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        fontSize = container.lenient(Double.self, .fontSize).map { Float($0) }
        background = container.lenient(String.self, .background)
        foreground = container.lenient(String.self, .foreground)
        cursor = container.lenient(String.self, .cursor)
        palette = container.lenient(LossyColorList.self, .palette)?.colors
        cursorText = container.lenient(String.self, .cursorText)
        selectionBackground = container.lenient(String.self, .selectionBackground)
        selectionForeground = container.lenient(String.self, .selectionForeground)
        boldIsBright = container.lenient(Bool.self, .boldIsBright)
        lineHeight = container.lenient(Double.self, .lineHeight).flatMap { $0.isFinite && $0 > 0 ? $0 : nil }
    }

    private enum CodingKeys: String, CodingKey {
        case fontSize, background, foreground, cursor, palette
        case cursorText, selectionBackground, selectionForeground, boldIsBright, lineHeight
    }

    /// A palette whose slots may be `null` or garbage (read as `nil`).
    private struct LossyColorList: Decodable {
        var colors: [String?]

        init(from decoder: Decoder) throws {
            var container = try decoder.unkeyedContainer()
            var colors: [String?] = []
            while !container.isAtEnd {
                if let color = try? container.decode(String.self) {
                    colors.append(color)
                } else {
                    colors.append(nil)
                    _ = try? container.decode(Discard.self)
                }
            }
            self.colors = colors
        }

        private struct Discard: Decodable {
            init(from _: Decoder) throws {}
        }
    }

    /// `adjust-cell-height` for `lineHeight`: `lineHeight` multiplies the
    /// cell height, Ghostty adds a percentage of the font's cell height, so
    /// 1.1 is `10%` (rounded to whole percent); nil when the font's own
    /// height applies.
    /// Clamped to 0.5–4 (an absurd value from the web would otherwise
    /// overflow the conversion).
    var cellHeightAdjustment: String? {
        let height = min(max(lineHeight ?? Appearance.defaultLineHeight, 0.5), 4)
        guard abs(height - 1) >= 0.005 else { return nil }
        return "\(Int(((height - 1) * 100).rounded()))%"
    }

    /// A Ghostty app for terminals of this look. Built with an empty theme:
    /// the package's default theme (Afterglow when macOS is dark, Alabaster
    /// when light) renders after the configuration and would override every
    /// color raum sends, and follow the OS instead of raum's theme.
    ///
    /// `scrollbackLimit`: the scrollback every surface of this app gets
    /// (Ghostty fixes it per surface at creation; a deepened terminal lives
    /// on an app with a larger one, contract 8).
    @MainActor
    func makeController(scrollbackLimit: Int = TerminalScrollback.limitBytes) -> TerminalController {
        let controller = TerminalController(configuration: .default, theme: TerminalTheme())
        controller.setTerminalConfiguration(configuration(scrollbackLimit: scrollbackLimit))
        return controller
    }

    func configuration(scrollbackLimit: Int = TerminalScrollback.limitBytes) -> TerminalConfiguration {
        TerminalConfiguration { builder in
            if let fontSize { builder.withFontSize(fontSize) }
            if let background { builder.withBackground(background) }
            if let foreground { builder.withForeground(foreground) }
            if let cursor { builder.withCursorColor(cursor) }
            if let cursorText { builder.withCursorText(cursorText) }
            if let selectionBackground { builder.withSelectionBackground(selectionBackground) }
            if let selectionForeground { builder.withSelectionForeground(selectionForeground) }
            for (index, color) in (palette ?? []).enumerated() where index < 256 {
                if let color { builder.withPalette(index, color: color) }
            }
            // Ghostty draws bold in the bright colors only with
            // `bold-color = bright`.
            if boldIsBright ?? true { builder.withBoldColor("bright") }
            if let adjustment = cellHeightAdjustment { builder.withCustom("adjust-cell-height", adjustment) }
            // Thickened glyphs, at Ghostty's default strength: the weight
            // raum's text had in the web terminal, on dark and light themes
            // alike. At the font's own weight it reads thin.
            builder.withFontThicken(true)
            // A gutter left and right, in the terminal's own background, so
            // text does not start at the pane's edge. Unbalanced: the left
            // inset stays exactly `TerminalPadding.x` (`GhosttyText.cell`).
            builder.withWindowPaddingX(TerminalPadding.x)
            builder.withWindowPaddingY(0)
            builder.withCustom("window-padding-balance", "false")
            // Contract 7: shells live here too. A generous, bounded history
            // (`TerminalScrollback`); copy-on-select is raum's own (on
            // release, to the general pasteboard; Ghostty's would write the
            // selection clipboard nothing reads); and raum's macOS editing
            // chords (`TerminalKeys.naturalEditing`), for every kind of pane.
            builder.withCustom("scrollback-limit", "\(scrollbackLimit)")
            builder.withCustom("copy-on-select", "false")
            for keybind in TerminalKeys.keybinds {
                builder.withCustom("keybind", keybind)
            }
        }
    }
}

/// The terminal's inner gutter, in points, drawn by Ghostty in the
/// terminal background.
enum TerminalPadding {
    static let x = 8
}

extension KeyedDecodingContainer {
    /// The value for `key`, or nil when it is missing, null or of another type.
    func lenient<T: Decodable>(_ type: T.Type, _ key: Key) -> T? {
        (try? decodeIfPresent(type, forKey: key)) ?? nil
    }
}
