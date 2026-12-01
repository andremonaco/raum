import CoreGraphics
import Foundation

/// An sRGB color with straight (not premultiplied) alpha, components 0…1.
///
/// Parses the CSS color strings the web side can send and reproduces the
/// `color-mix(in oklab, …)` arithmetic the web chrome's CSS uses, so derived
/// colors (hover chips, the inverted header's text) match the web exactly.
struct RGBA: Equatable, CustomStringConvertible {
    var r: Double
    var g: Double
    var b: Double
    var a: Double

    init(_ r: Double, _ g: Double, _ b: Double, _ a: Double = 1) {
        self.r = r
        self.g = g
        self.b = b
        self.a = a
    }

    static let clear = RGBA(0, 0, 0, 0)
    static let black = RGBA(0, 0, 0, 1)
    static let white = RGBA(1, 1, 1, 1)

    var cgColor: CGColor {
        CGColor(srgbRed: r, green: g, blue: b, alpha: a)
    }

    var description: String {
        String(format: "rgba(%.3f, %.3f, %.3f, %.3f)", r, g, b, a)
    }

    /// `#rrggbb`, with an `aa` suffix when not opaque.
    var hex: String {
        func byte(_ value: Double) -> Int { Int((min(max(value, 0), 1) * 255).rounded()) }
        if a >= 1 {
            return String(format: "#%02x%02x%02x", byte(r), byte(g), byte(b))
        }
        return String(format: "#%02x%02x%02x%02x", byte(r), byte(g), byte(b), byte(a))
    }

    /// The same color with its alpha multiplied by `factor`
    /// (`color-mix(in oklab, c p%, transparent)` is `c.withAlpha(p)`).
    func withAlpha(_ factor: Double) -> RGBA {
        RGBA(r, g, b, a * min(max(factor, 0), 1))
    }

    /// `color-mix(in oklab, self p%, other)` with `p = weight` (0…1):
    /// premultiplied interpolation in Oklab, as CSS Color 5 specifies.
    func mixed(with other: RGBA, weight: Double) -> RGBA {
        let p1 = min(max(weight, 0), 1)
        let p2 = 1 - p1
        let alpha = a * p1 + other.a * p2
        guard alpha > 0 else { return .clear }
        let lab1 = oklab
        let lab2 = other.oklab
        let l = (lab1.l * a * p1 + lab2.l * other.a * p2) / alpha
        let aa = (lab1.a * a * p1 + lab2.a * other.a * p2) / alpha
        let bb = (lab1.b * a * p1 + lab2.b * other.a * p2) / alpha
        return RGBA(oklab: (l, aa, bb), alpha: alpha)
    }

    /// Source-over compositing of `self` on top of `below`, in sRGB as
    /// browsers composite.
    func over(_ below: RGBA) -> RGBA {
        let alpha = a + below.a * (1 - a)
        guard alpha > 0 else { return .clear }
        func channel(_ top: Double, _ bottom: Double) -> Double {
            (top * a + bottom * below.a * (1 - a)) / alpha
        }
        return RGBA(channel(r, below.r), channel(g, below.g), channel(b, below.b), alpha)
    }

    // MARK: Oklab

    var oklab: (l: Double, a: Double, b: Double) {
        let lr = RGBA.linear(r), lg = RGBA.linear(g), lb = RGBA.linear(b)
        let l = 0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb
        let m = 0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb
        let s = 0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb
        let l3 = cbrt(l), m3 = cbrt(m), s3 = cbrt(s)
        return (
            0.2104542553 * l3 + 0.7936177850 * m3 - 0.0040720468 * s3,
            1.9779984951 * l3 - 2.4285922050 * m3 + 0.4505937099 * s3,
            0.0259040371 * l3 + 0.7827717662 * m3 - 0.8086757660 * s3
        )
    }

    init(oklab lab: (l: Double, a: Double, b: Double), alpha: Double = 1) {
        let l3 = lab.l + 0.3963377774 * lab.a + 0.2158037573 * lab.b
        let m3 = lab.l - 0.1055613458 * lab.a - 0.0638541728 * lab.b
        let s3 = lab.l - 0.0894841775 * lab.a - 1.2914855480 * lab.b
        let l = l3 * l3 * l3, m = m3 * m3 * m3, s = s3 * s3 * s3
        let lr = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s
        let lg = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s
        let lb = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
        self.init(
            RGBA.clamped(RGBA.gamma(lr)),
            RGBA.clamped(RGBA.gamma(lg)),
            RGBA.clamped(RGBA.gamma(lb)),
            RGBA.clamped(alpha)
        )
    }

    private static func linear(_ c: Double) -> Double {
        c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
    }

    private static func gamma(_ c: Double) -> Double {
        c <= 0.0031308 ? 12.92 * c : 1.055 * pow(c, 1 / 2.4) - 0.055
    }

    private static func clamped(_ c: Double) -> Double { min(max(c, 0), 1) }

    // MARK: Parsing

    /// Parses `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`,
    /// `color(srgb …)`, `oklab()`, `oklch()`, `transparent` and a few names.
    /// Returns nil for anything else (including `var()` and `color-mix()`).
    init?(css raw: String) {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !text.isEmpty else { return nil }
        if text.hasPrefix("#") {
            guard let parsed = RGBA.parseHex(String(text.dropFirst())) else { return nil }
            self = parsed
            return
        }
        switch text {
        case "transparent": self = .clear; return
        case "black": self = .black; return
        case "white": self = .white; return
        default: break
        }
        guard let open = text.firstIndex(of: "("), text.hasSuffix(")") else { return nil }
        let name = text[..<open].trimmingCharacters(in: .whitespaces)
        let inner = String(text[text.index(after: open) ..< text.index(before: text.endIndex)])
        guard let args = RGBA.arguments(inner) else { return nil }
        switch name {
        case "rgb", "rgba":
            guard args.channels.count == 3 else { return nil }
            var channels: [Double] = []
            for token in args.channels {
                guard let value = RGBA.number(token, percentOf: 255) else { return nil }
                channels.append(RGBA.clamped(value / 255))
            }
            guard let alpha = RGBA.alpha(args.alpha) else { return nil }
            self.init(channels[0], channels[1], channels[2], alpha)
        case "color":
            guard args.channels.count == 4, args.channels[0] == "srgb" else { return nil }
            var channels: [Double] = []
            for token in args.channels.dropFirst() {
                guard let value = RGBA.number(token, percentOf: 1) else { return nil }
                channels.append(RGBA.clamped(value))
            }
            guard let alpha = RGBA.alpha(args.alpha) else { return nil }
            self.init(channels[0], channels[1], channels[2], alpha)
        case "oklab":
            guard args.channels.count == 3,
                  let l = RGBA.number(args.channels[0], percentOf: 1),
                  let a = RGBA.number(args.channels[1], percentOf: 0.4),
                  let b = RGBA.number(args.channels[2], percentOf: 0.4),
                  let alpha = RGBA.alpha(args.alpha)
            else { return nil }
            self.init(oklab: (l, a, b), alpha: alpha)
        case "oklch":
            guard args.channels.count == 3,
                  let l = RGBA.number(args.channels[0], percentOf: 1),
                  let chroma = RGBA.number(args.channels[1], percentOf: 0.4),
                  let hue = RGBA.degrees(args.channels[2]),
                  let alpha = RGBA.alpha(args.alpha)
            else { return nil }
            let radians = hue * .pi / 180
            self.init(oklab: (l, chroma * cos(radians), chroma * sin(radians)), alpha: alpha)
        default:
            return nil
        }
    }

    private static func parseHex(_ digits: String) -> RGBA? {
        guard digits.allSatisfy(\.isHexDigit) else { return nil }
        let expanded: String
        switch digits.count {
        case 3, 4: expanded = digits.map { "\($0)\($0)" }.joined()
        case 6, 8: expanded = digits
        default: return nil
        }
        var values: [Double] = []
        var index = expanded.startIndex
        while index < expanded.endIndex {
            let next = expanded.index(index, offsetBy: 2)
            guard let byte = UInt8(expanded[index ..< next], radix: 16) else { return nil }
            values.append(Double(byte) / 255)
            index = next
        }
        return RGBA(values[0], values[1], values[2], values.count == 4 ? values[3] : 1)
    }

    /// Splits `a, b, c, d` or `a b c / d` into channel tokens and alpha.
    private static func arguments(_ inner: String) -> (channels: [String], alpha: String?)? {
        var body = inner
        var alpha: String?
        if let slash = inner.firstIndex(of: "/") {
            body = String(inner[..<slash])
            alpha = inner[inner.index(after: slash)...].trimmingCharacters(in: .whitespaces)
        }
        let tokens = body
            .replacingOccurrences(of: ",", with: " ")
            .split(separator: " ")
            .map(String.init)
        guard !tokens.isEmpty else { return nil }
        // Legacy comma syntax: `rgba(r, g, b, a)` carries alpha as a 4th value.
        if alpha == nil, inner.contains(","), tokens.count == 4 {
            return (Array(tokens.prefix(3)), tokens[3])
        }
        return (tokens, alpha)
    }

    /// A number, or a percentage of `percentOf`. `none` reads as 0.
    private static func number(_ token: String, percentOf full: Double) -> Double? {
        if token == "none" { return 0 }
        if token.hasSuffix("%") {
            guard let value = Double(token.dropLast()) else { return nil }
            return value / 100 * full
        }
        return Double(token)
    }

    private static func degrees(_ token: String) -> Double? {
        if token == "none" { return 0 }
        for (suffix, factor) in [("deg", 1.0), ("grad", 0.9), ("rad", 180 / Double.pi), ("turn", 360.0)]
            where token.hasSuffix(suffix)
        {
            return Double(token.dropLast(suffix.count)).map { $0 * factor }
        }
        return Double(token)
    }

    private static func alpha(_ token: String?) -> Double? {
        guard let token else { return 1 }
        return number(token, percentOf: 1).map(clamped)
    }
}
