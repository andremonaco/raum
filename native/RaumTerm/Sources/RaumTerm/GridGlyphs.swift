import AppKit

/// The header's glyphs: the harness kind icons, as the web draws them
/// (`frontend/src/components/icons/{claude-code,codex,opencode,shell}.tsx`),
/// and the chrome glyphs (`+`, close, minimize, maximize, restore; only the
/// `+` and close still have web twins, in `terminal-grid/glyphs.tsx`). The
/// review glyph is the eye of `native/PLAN.md` contract 5: the path
/// `M1 6C2.4 3.6 4 2.5 6 2.5S9.6 3.6 11 6C9.6 8.4 8 9.5 6 9.5S2.4 8.4 1 6Z`
/// and a circle of radius 1.5 at (6, 6), stroke 1.6, round joins. The link
/// glyph (copy session reference) is a chain link: two brackets of radius
/// 2.5, `M4.5 8.5H3.5A2.5 2.5 0 0 1 3.5 3.5H4.5` and its mirror
/// `M7.5 3.5H8.5A2.5 2.5 0 0 1 8.5 8.5H7.5`, joined by `M4 6H8`.
@MainActor
enum GridGlyphs {
    // MARK: Kind icons

    /// SVG source per pane kind. `currentColor` is replaced by the tab's text
    /// color; the Claude and Codex marks keep their brand colors on the drag
    /// card and are monochrome in the tab.
    ///
    /// Path data must spell out every number: CoreSVG rejects an arc whose
    /// flags run into the next number (`0 012.285`, which browsers accept)
    /// and drops the rest of the path, which is how the Codex logo came out
    /// cut on the drag card.
    nonisolated static let kindSVG: [String: String] = [
        "claude-code": """
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1200 1200"><path fill="#d97757" d="M 233.959793 800.214905 L 468.644287 668.536987 L 472.590637 657.100647 L 468.644287 650.738403 L 457.208069 650.738403 L 417.986633 648.322144 L 283.892639 644.69812 L 167.597321 639.865845 L 54.926208 633.825623 L 26.577238 627.785339 L 3.3e-05 592.751709 L 2.73832 575.27533 L 26.577238 559.248352 L 60.724873 562.228149 L 136.187973 567.382629 L 249.422867 575.194763 L 331.570496 580.026978 L 453.261841 592.671082 L 472.590637 592.671082 L 475.328857 584.859009 L 468.724915 580.026978 L 463.570557 575.194763 L 346.389313 495.785217 L 219.543671 411.865906 L 153.100723 363.543762 L 117.181267 339.060425 L 99.060455 316.107361 L 91.248367 266.01355 L 123.865784 230.093994 L 167.677887 233.073853 L 178.872513 236.053772 L 223.248367 270.201477 L 318.040283 343.570496 L 441.825592 434.738342 L 459.946411 449.798706 L 467.194672 444.64447 L 468.080597 441.020203 L 459.946411 427.409485 L 392.617493 305.718323 L 320.778564 181.932983 L 288.80542 130.630859 L 280.348999 99.865845 C 277.369171 87.221436 275.194641 76.590698 275.194641 63.624268 L 312.322174 13.20813 L 332.8591 6.604126 L 382.389313 13.20813 L 403.248352 31.328979 L 434.013519 101.71814 L 483.865753 212.537048 L 561.181274 363.221497 L 583.812134 407.919434 L 595.892639 449.315491 L 600.40271 461.959839 L 608.214783 461.959839 L 608.214783 454.711609 L 614.577271 369.825623 L 626.335632 265.61084 L 637.771851 131.516846 L 641.718201 93.745117 L 660.402832 48.483276 L 697.530334 24.000122 L 726.52356 37.852417 L 750.362549 72 L 747.060486 94.067139 L 732.886047 186.201416 L 705.100708 330.52356 L 686.979919 427.167847 L 697.530334 427.167847 L 709.61084 415.087341 L 758.496704 350.174561 L 840.644348 247.490051 L 876.885925 206.738342 L 919.167847 161.71814 L 946.308838 140.29541 L 997.61084 140.29541 L 1035.38269 196.429626 L 1018.469849 254.416199 L 965.637634 321.422852 L 921.825562 378.201538 L 859.006714 462.765259 L 819.785278 530.41626 L 823.409424 535.812073 L 832.75177 534.92627 L 974.657776 504.724915 L 1051.328979 490.872559 L 1142.818848 475.167786 L 1184.214844 494.496582 L 1188.724854 514.147644 L 1172.456421 554.335693 L 1074.604126 578.496765 L 959.838989 601.449829 L 788.939636 641.879272 L 786.845764 643.409485 L 789.261841 646.389343 L 866.255127 653.637634 L 899.194702 655.409424 L 979.812134 655.409424 L 1129.932861 666.604187 L 1169.154419 692.537109 L 1192.671265 724.268677 L 1188.724854 748.429688 L 1128.322144 779.194641 L 1046.818848 759.865845 L 856.590759 714.604126 L 791.355774 698.335754 L 782.335693 698.335754 L 782.335693 703.731567 L 836.69812 756.885986 L 936.322205 846.845581 L 1061.073975 962.81897 L 1067.436279 991.490112 L 1051.409424 1014.120911 L 1034.496704 1011.704712 L 924.885986 929.234924 L 882.604126 892.107544 L 786.845764 811.48999 L 780.483276 811.48999 L 780.483276 819.946289 L 802.550415 852.241699 L 919.087341 1027.409424 L 925.127625 1081.127686 L 916.671204 1098.604126 L 886.469849 1109.154419 L 853.288696 1103.114136 L 785.073914 1007.355835 L 714.684631 899.516785 L 657.906067 802.872498 L 650.979858 806.81897 L 617.476624 1167.704834 L 601.771851 1186.147705 L 565.530212 1200 L 535.328857 1177.046997 L 519.302124 1139.919556 L 535.328857 1066.550537 L 554.657776 970.792053 L 570.362488 894.68457 L 584.536926 800.134277 L 592.993347 768.724976 L 592.429626 766.630859 L 585.503479 767.516968 L 514.22821 865.369263 L 405.825531 1011.865906 L 320.053711 1103.677979 L 299.516815 1111.812256 L 263.919525 1093.369263 L 267.221497 1060.429688 L 287.114136 1031.114136 L 405.825531 880.107361 L 477.422913 786.52356 L 523.651062 732.483276 L 523.328918 724.671265 L 520.590698 724.671265 L 205.288605 929.395935 L 149.154434 936.644409 L 124.993355 914.01355 L 127.973183 876.885986 L 139.409409 864.80542 L 234.201385 799.570435 L 233.879227 799.8927 Z"/></svg>
        """,
        "codex": """
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="3 3 18 18"><path fill="url(#g)" d="M 9.064 3.344 a 4.578 4.578 0 0 1 2.285 -.312 c 1 .115 1.891 .54 2.673 1.275 .01 .01 .024 .017 .037 .021 a .09 .09 0 0 0 .043 0 4.55 4.55 0 0 1 3.046 .275 l .047 .022 .116 .057 a 4.581 4.581 0 0 1 2.188 2.399 c .209 .51 .313 1.041 .315 1.595 a 4.24 4.24 0 0 1 -.134 1.223 .123 .123 0 0 0 .03 .115 c .594 .607 .988 1.330 1.183 2.17 .289 1.425 -.007 2.71 -.887 3.854 l -.136 .166 a 4.548 4.548 0 0 1 -2.201 1.388 .123 .123 0 0 0 -.081 .076 c -.191 .551 -.383 1.023 -.74 1.494 -.9 1.187 -2.222 1.846 -3.711 1.838 -1.187 -.006 -2.239 -.44 -3.157 -1.302 a .107 .107 0 0 0 -.105 -.024 c -.388 .125 -.78 .143 -1.204 .138 a 4.441 4.441 0 0 1 -1.945 -.466 4.544 4.544 0 0 1 -1.61 -1.335 c -.152 -.202 -.303 -.392 -.414 -.617 a 5.810 5.810 0 0 1 -.37 -.961 4.582 4.582 0 0 1 -.014 -2.298 .124 .124 0 0 0 .006 -.056 .085 .085 0 0 0 -.027 -.048 4.467 4.467 0 0 1 -1.034 -1.651 3.896 3.896 0 0 1 -.251 -1.192 5.189 5.189 0 0 1 .141 -1.600 c .337 -1.112 .982 -1.985 1.933 -2.618 .212 -.141 .413 -.251 .601 -.330 .215 -.089 .430 -.164 .646 -.227 a .098 .098 0 0 0 .065 -.066 4.510 4.510 0 0 1 .829 -1.615 4.535 4.535 0 0 1 1.837 -1.388 z m 3.482 10.565 a .637 .637 0 0 0 0 1.272 h 3.636 a .637 .637 0 1 0 0 -1.272 h -3.636 z M 8.462 9.230 a .637 .637 0 0 0 -1.106 .631 l 1.272 2.224 -1.266 2.136 a .636 .636 0 1 0 1.095 .649 l 1.454 -2.455 a .636 .636 0 0 0 .005 -.640 L 8.462 9.230 z"/><defs><linearGradient id="g" gradientUnits="userSpaceOnUse" x1="12" x2="12" y1="3" y2="21"><stop stop-color="#B1A7FF"/><stop offset=".5" stop-color="#7A9DFF"/><stop offset="1" stop-color="#3941FF"/></linearGradient></defs></svg>
        """,
        "opencode": """
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 300" fill="none"><path d="M180 240H60V120H180V240Z" fill="currentColor" opacity="0.6"/><path d="M180 60H60V240H180V60ZM240 300H0V0H240V300Z" fill="currentColor"/></svg>
        """,
        "shell": """
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="4 17 10 11 4 5"/><line x1="12" y1="19" x2="20" y2="19"/></svg>
        """,
    ]

    private static var kindCache: [String: NSImage] = [:]

    static func hasKindIcon(_ kind: String) -> Bool { kindSVG[kind] != nil }

    /// The view box of a kind's logo (its aspect ratio), or zero.
    nonisolated static func viewBox(_ kind: String) -> CGSize {
        guard let source = kindSVG[kind],
              let range = source.range(of: #"viewBox="([^"]*)""#, options: .regularExpression)
        else { return .zero }
        let numbers = source[range].dropFirst("viewBox=\"".count).dropLast()
            .split(whereSeparator: { $0 == " " || $0 == "," }).compactMap { Double($0) }
        guard numbers.count == 4 else { return .zero }
        return CGSize(width: numbers[2], height: numbers[3])
    }

    /// The kind icon in `color` (for `currentColor`), or nil for unknown kinds
    /// or when this macOS cannot read SVG. `monochrome`: every filled path in
    /// `color`, brand marks included (the tab).
    static func kindIcon(_ kind: String, color: RGBA, monochrome: Bool = false) -> NSImage? {
        guard var source = kindSVG[kind] else { return nil }
        if monochrome { source = monochromeSVG(source) }
        let usesColor = source.contains("currentColor")
        let key = usesColor ? "\(kind)|\(color.hex)" : kind
        if let cached = kindCache[key] { return cached }
        let svg = usesColor ? source.replacingOccurrences(of: "currentColor", with: color.hex) : source
        guard let data = svg.data(using: .utf8), let image = NSImage(data: data) else { return nil }
        if kindCache.count > 256 { kindCache.removeAll() }
        kindCache[key] = image
        return image
    }

    /// `svg path { fill: currentColor }`: every path's own fill (a brand
    /// colour, a gradient) becomes `currentColor`; unfilled ones stay so.
    nonisolated static func monochromeSVG(_ source: String) -> String {
        var result = ""
        var rest = Substring(source)
        while let open = rest.range(of: "<path") {
            result += rest[..<open.lowerBound]
            guard let close = rest[open.lowerBound...].firstIndex(of: ">") else {
                rest = rest[open.lowerBound...]
                break
            }
            var element = String(rest[open.lowerBound ... close])
            if let fill = element.range(of: #"fill="([^"]*)""#, options: .regularExpression) {
                let value = element[fill].dropFirst("fill=\"".count).dropLast()
                if value != "none" { element.replaceSubrange(fill, with: #"fill="currentColor""#) }
            }
            result += element
            rest = rest[rest.index(after: close)...]
        }
        return result + rest
    }

    // MARK: Chrome glyphs

    enum Chrome {
        case plus, minus, maximize, restore, close, review, link, clipboard, scrollToBottom, terminal
    }

    /// Stroke of every chrome glyph, in units of the 12×12 view box.
    static let strokeWidth: CGFloat = 1.6

    /// Strokes `glyph` (authored in a 12×12 viewBox, y down) into `rect` of a
    /// flipped view, the way the web's 10×10 SVGs render: stroke 1.6 units.
    static func draw(_ glyph: Chrome, in rect: CGRect, color: RGBA) {
        let scale = rect.width / 12
        func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: rect.minX + x * scale, y: rect.minY + y * scale)
        }
        func roundedRect(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat) -> NSBezierPath {
            NSBezierPath(
                roundedRect: CGRect(origin: point(x, y), size: CGSize(width: w * scale, height: h * scale)),
                xRadius: scale, yRadius: scale
            )
        }
        let path = NSBezierPath()
        /// Shapes filled rather than stroked (the clipboard's clip).
        let solid = NSBezierPath()
        switch glyph {
        case .plus:
            path.move(to: point(6, 2)); path.line(to: point(6, 10))
            path.move(to: point(2, 6)); path.line(to: point(10, 6))
            path.lineCapStyle = .round
        case .minus:
            path.move(to: point(2, 6)); path.line(to: point(10, 6))
            path.lineCapStyle = .round
        case .maximize:
            path.append(roundedRect(2, 2, 8, 8))
        case .restore:
            path.append(roundedRect(4, 2, 6, 6))
            path.append(roundedRect(2, 4, 6, 6))
        case .close:
            path.move(to: point(3, 3)); path.line(to: point(9, 9))
            path.move(to: point(9, 3)); path.line(to: point(3, 9))
            path.lineCapStyle = .round
        case .scrollToBottom:
            path.move(to: point(6, 1)); path.line(to: point(6, 7.5))
            path.move(to: point(3, 4.5)); path.line(to: point(6, 7.5)); path.line(to: point(9, 4.5))
            path.move(to: point(2.5, 11)); path.line(to: point(9.5, 11))
            path.lineJoinStyle = .round
            path.lineCapStyle = .round
        case .review:
            // The lids: two arcs meeting at the corners of the eye.
            // (The SVG's `S` segments, with their mirrored control points.)
            path.move(to: point(1, 6))
            path.curve(to: point(6, 2.5), controlPoint1: point(2.4, 3.6), controlPoint2: point(4, 2.5))
            path.curve(to: point(11, 6), controlPoint1: point(8, 2.5), controlPoint2: point(9.6, 3.6))
            path.curve(to: point(6, 9.5), controlPoint1: point(9.6, 8.4), controlPoint2: point(8, 9.5))
            path.curve(to: point(1, 6), controlPoint1: point(4, 9.5), controlPoint2: point(2.4, 8.4))
            path.close()
            // The pupil.
            path.appendOval(in: CGRect(origin: point(4.5, 4.5), size: CGSize(width: 3 * scale, height: 3 * scale)))
            path.lineJoinStyle = .round
            path.lineCapStyle = .round
        case .link:
            // Each bracket is a half circle (two quarter Béziers) with a
            // short straight end above and below.
            let k: CGFloat = 0.5523 * 2.5
            path.move(to: point(4.5, 8.5)); path.line(to: point(3.5, 8.5))
            path.curve(to: point(1, 6), controlPoint1: point(3.5 - k, 8.5), controlPoint2: point(1, 6 + k))
            path.curve(to: point(3.5, 3.5), controlPoint1: point(1, 6 - k), controlPoint2: point(3.5 - k, 3.5))
            path.line(to: point(4.5, 3.5))
            path.move(to: point(7.5, 3.5)); path.line(to: point(8.5, 3.5))
            path.curve(to: point(11, 6), controlPoint1: point(8.5 + k, 3.5), controlPoint2: point(11, 6 - k))
            path.curve(to: point(8.5, 8.5), controlPoint1: point(11, 6 + k), controlPoint2: point(8.5 + k, 8.5))
            path.line(to: point(7.5, 8.5))
            path.move(to: point(4, 6)); path.line(to: point(8, 6))
            path.lineJoinStyle = .round
            path.lineCapStyle = .round
        case .clipboard:
            // "Copied": a board, open at the top where a solid clip stands
            // above it, and a check on it. A stroked clip runs into the
            // board's top at 11 pt and reads as a notepad's binding.
            let k: CGFloat = 0.5523
            path.move(to: point(7.8, 2.6)); path.line(to: point(8.8, 2.6))
            path.curve(to: point(9.8, 3.6), controlPoint1: point(8.8 + k, 2.6), controlPoint2: point(9.8, 3.6 - k))
            path.line(to: point(9.8, 10.2))
            path.curve(to: point(8.8, 11.2), controlPoint1: point(9.8, 10.2 + k), controlPoint2: point(8.8 + k, 11.2))
            path.line(to: point(3.2, 11.2))
            path.curve(to: point(2.2, 10.2), controlPoint1: point(3.2 - k, 11.2), controlPoint2: point(2.2, 10.2 + k))
            path.line(to: point(2.2, 3.6))
            path.curve(to: point(3.2, 2.6), controlPoint1: point(2.2, 3.6 - k), controlPoint2: point(3.2 - k, 2.6))
            path.line(to: point(4.2, 2.6))
            path.move(to: point(4.3, 7.2)); path.line(to: point(5.6, 8.5)); path.line(to: point(7.8, 6.1))
            path.lineJoinStyle = .round
            path.lineCapStyle = .round
            solid.append(NSBezierPath(
                roundedRect: CGRect(origin: point(4.2, 0.8), size: CGSize(width: 3.6 * scale, height: 2.8 * scale)),
                xRadius: 0.8 * scale, yRadius: 0.8 * scale
            ))
        case .terminal:
            // A prompt: `>` and the cursor after it.
            path.move(to: point(2, 3)); path.line(to: point(5.5, 6)); path.line(to: point(2, 9))
            path.move(to: point(7, 9.5)); path.line(to: point(10.5, 9.5))
            path.lineJoinStyle = .round
            path.lineCapStyle = .round
        }
        path.lineWidth = strokeWidth * scale
        let ink = NSColor(cgColor: color.cgColor)
        ink?.setStroke()
        path.stroke()
        if !solid.isEmpty {
            ink?.setFill()
            solid.fill()
        }
    }
}
