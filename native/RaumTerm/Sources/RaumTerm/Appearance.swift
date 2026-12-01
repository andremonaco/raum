import Foundation
import GhosttyTerminal

/// What the web UI controls about a terminal's look, as JSON:
/// `{ "fontSize": 13, "background": "#rrggbb", "foreground": "#rrggbb",
///    "cursor": "#rrggbb", "palette": ["#rrggbb", ... 16] }` — every key optional.
///
/// The per-pane API receives it on its own (`raum_term_create`,
/// `raum_term_configure`); the grid receives it as the snapshot's
/// `theme.terminal`.
struct Appearance: Decodable, Equatable {
    var fontSize: Float?
    var background: String?
    var foreground: String?
    var cursor: String?
    var palette: [String]?

    init(
        fontSize: Float? = nil,
        background: String? = nil,
        foreground: String? = nil,
        cursor: String? = nil,
        palette: [String]? = nil
    ) {
        self.fontSize = fontSize
        self.background = background
        self.foreground = foreground
        self.cursor = cursor
        self.palette = palette
    }

    /// Lenient: a key of the wrong type is treated as missing instead of
    /// failing the whole appearance.
    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        fontSize = container.lenient(Double.self, .fontSize).map { Float($0) }
        background = container.lenient(String.self, .background)
        foreground = container.lenient(String.self, .foreground)
        cursor = container.lenient(String.self, .cursor)
        palette = container.lenient([String].self, .palette)
    }

    private enum CodingKeys: String, CodingKey {
        case fontSize, background, foreground, cursor, palette
    }

    static func parse(_ json: UnsafePointer<CChar>?) -> Appearance {
        guard let json,
              let data = String(cString: json).data(using: .utf8),
              let parsed = try? JSONDecoder().decode(Appearance.self, from: data)
        else { return Appearance() }
        return parsed
    }

    func configuration() -> TerminalConfiguration {
        TerminalConfiguration { builder in
            if let fontSize { builder.withFontSize(fontSize) }
            if let background { builder.withBackground(background) }
            if let foreground { builder.withForeground(foreground) }
            if let cursor { builder.withCursorColor(cursor) }
            for (index, color) in (palette ?? []).enumerated() where index < 256 {
                builder.withPalette(index, color: color)
            }
            // The chrome around the terminal draws the pane's own padding.
            builder.withWindowPaddingX(0)
            builder.withWindowPaddingY(0)
        }
    }
}

extension KeyedDecodingContainer {
    /// The value for `key`, or nil when it is missing, null or of another type.
    func lenient<T: Decodable>(_ type: T.Type, _ key: Key) -> T? {
        (try? decodeIfPresent(type, forKey: key)) ?? nil
    }
}
