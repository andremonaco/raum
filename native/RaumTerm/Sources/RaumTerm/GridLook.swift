import CoreGraphics
import Foundation

// Pure description of how a pane's edge is drawn: its box-shadow state and
// the rings around and inside its rounded frame. No AppKit: everything here
// is unit-tested.
//
// On the web a pane has ONE `box-shadow`, and whichever rule wins replaces
// it entirely (resting shadow, focused shadow, unread ring and glow, file
// drop, the drag-time shrink, the lifted and the snapped card, the maximize
// lift). The grid draws exactly one of these looks at a time and cross-fades
// between them (`box-shadow 240ms ease`), so no two of them ever share the
// pane's edge.

/// One CSS outer `box-shadow` (`x y blur spread color`).
struct OuterShadow: Equatable {
    var color: RGBA
    var x: CGFloat = 0
    var y: CGFloat = 0
    var blur: CGFloat
    var spread: CGFloat = 0

    init(color: RGBA, x: CGFloat = 0, y: CGFloat = 0, blur: CGFloat, spread: CGFloat = 0) {
        self.color = color
        self.x = x
        self.y = y
        self.blur = blur
        self.spread = spread
    }

    /// A CSS `box-shadow` value, as written (`0 1px 2px rgb(0 0 0 / 0.5)`)
    /// or as computed (`rgba(0, 0, 0, 0.5) 0px 1px 2px 0px`). `none` is no
    /// shadow; `inset` shadows are skipped (the grid draws those as rings).
    /// Nil when any part is unreadable.
    static func parseList(_ css: String) -> [OuterShadow]? {
        let text = css.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return nil }
        if text.lowercased() == "none" { return [] }
        var shadows: [OuterShadow] = []
        for part in splitTopLevel(text, on: ",") {
            var lengths: [CGFloat] = []
            var color: RGBA?
            var inset = false
            for token in splitTopLevel(part, on: " ") {
                if token.lowercased() == "inset" {
                    inset = true
                } else if let length = length(token) {
                    lengths.append(length)
                } else if color == nil, let parsed = RGBA(css: token) {
                    color = parsed
                } else {
                    return nil
                }
            }
            guard (2 ... 4).contains(lengths.count) else { return nil }
            if inset { continue }
            shadows.append(OuterShadow(
                color: color ?? .black,
                x: lengths[0],
                y: lengths[1],
                blur: lengths.count > 2 ? max(0, lengths[2]) : 0,
                spread: lengths.count > 3 ? lengths[3] : 0
            ))
        }
        return shadows
    }

    /// `12px`, `-0.5px` or a bare `0`.
    private static func length(_ token: String) -> CGFloat? {
        let lower = token.lowercased()
        if lower.hasSuffix("px"), let value = Double(lower.dropLast(2)) { return CGFloat(value) }
        if let value = Double(lower), value == 0 { return 0 }
        return nil
    }

    /// Split at `separator` outside parentheses, dropping empty parts.
    static func splitTopLevel(_ text: String, on separator: Character) -> [String] {
        var parts: [String] = []
        var depth = 0
        var current = ""
        for character in text {
            if character == "(" { depth += 1 }
            if character == ")" { depth = max(0, depth - 1) }
            if character == separator, depth == 0 {
                parts.append(current)
                current = ""
            } else {
                current.append(character)
            }
        }
        parts.append(current)
        return parts.map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
    }
}

/// A ring drawn along a pane's rounded frame: a stroke `width` wide whose
/// outer edge sits `inset` points inside the frame's edge (negative: outside
/// it). Its corner radius is always the frame's radius minus `inset`, so the
/// ring is concentric with the pane and never cuts across a corner.
struct PaneRing: Equatable {
    var inset: CGFloat
    var width: CGFloat
    var color: RGBA
    /// Pulses its opacity (the unread ring).
    var pulses = false
}

enum RingGeometry {
    /// The ring's outer edge, in the pane's own coordinates.
    /// A pane too small for the inset (0 × 0 before it is placed) gets an
    /// empty rect at its centre, never `CGRect.null`.
    static func frame(_ ring: PaneRing, paneSize size: CGSize) -> CGRect {
        let inset = CGRect(origin: .zero, size: size).insetBy(dx: ring.inset, dy: ring.inset)
        guard inset.isNull else { return inset }
        return CGRect(x: size.width / 2, y: size.height / 2, width: 0, height: 0)
    }

    /// The ring's outer corner radius: concentric with a frame of `radius`.
    static func radius(_ ring: PaneRing, paneRadius radius: CGFloat) -> CGFloat {
        max(0, radius - ring.inset)
    }
}

/// Which shadows and rings a pane wears.
enum PaneElevation: Equatable, CaseIterable {
    /// `--pane-shadow`.
    case rest
    /// The focused pane: `--pane-shadow-focus`.
    case focused
    /// An unacknowledged finished turn: inner and outer success rings and a
    /// glow.
    case unread
    /// A harness blocked on the user, in a pane they are not in: the unread
    /// look in the waiting colour.
    case waiting
    /// Files dragged over it.
    case fileDrop
    /// Every other pane while one is dragged.
    case shrunk
    /// The dragged card under the pointer.
    case lifted
    /// The dragged card in its landing slot.
    case snapped
    /// `--pane-shadow-lift` while a pane flies to or from the whole grid.
    case zoom

    /// By specificity, then source order, as in `styles.css`: the snapped
    /// card (0,3,0) over the lifted one; the drag-time shrink (0,5,0) over
    /// every resting state; the maximize lift (0,4,0); then the file drop,
    /// the unread ring and focus (all 0,2,0, later rules winning).
    ///
    /// Waiting has no web rule: it outranks the unread ring (a blocked
    /// harness is the more urgent of the two) but gives way to focus. Unread
    /// is acknowledged by focusing the pane; waiting lasts until the user
    /// answers, so once they are in the pane its tab's tint says it and the
    /// ring has done its work.
    static func resolve(
        focused: Bool,
        unread: Bool,
        waiting: Bool,
        fileDrop: Bool,
        shrunk: Bool,
        lifted: Bool,
        snapped: Bool,
        zooming: Bool
    ) -> PaneElevation {
        if snapped { return .snapped }
        if lifted { return .lifted }
        if shrunk { return .shrunk }
        if zooming { return .zoom }
        if fileDrop { return .fileDrop }
        if waiting && !focused { return .waiting }
        if unread { return .unread }
        if focused { return .focused }
        return .rest
    }
}

/// The shadows and rings of one elevation state.
struct PaneLook: Equatable {
    var shadows: [OuterShadow] = []
    /// The glow at the peak of its pulse, if it pulses (the unread look).
    var pulse: [OuterShadow]?
    var rings: [PaneRing] = []

    static func of(_ elevation: PaneElevation, palette: GridPalette) -> PaneLook {
        switch elevation {
        case .rest:
            return PaneLook(shadows: palette.paneShadow)
        case .focused:
            return PaneLook(shadows: palette.paneShadowFocused)
        case .zoom:
            return PaneLook(shadows: palette.paneShadowLift)
        case .unread:
            // `inset 0 0 0 2px success, 0 0 0 1px success/55%, 0 0 18px -4px
            // success/60%`, pulsing between 14 px / 50 % and 22 px / 75 %.
            return attention(palette.stateCompleted)
        case .waiting:
            return attention(palette.stateWaiting)
        case .fileDrop:
            // `outline: 3px solid fg/92%; outline-offset: -3px`, and
            // `0 0 0 1px accent/55%, 0 24px 58px -18px rgba(0,0,0,.78),
            // 0 0 34px -12px accent/70%` (`--project-accent`).
            let accent = palette.projectAccent
            return PaneLook(
                shadows: [
                    OuterShadow(color: RGBA(0, 0, 0, 0.78), y: 24, blur: 58, spread: -18),
                    OuterShadow(color: accent.withAlpha(0.70), blur: 34, spread: -12),
                ],
                rings: [
                    PaneRing(inset: 0, width: 3, color: palette.headerText.withAlpha(0.92)),
                    PaneRing(inset: -1, width: 1, color: accent.withAlpha(0.55)),
                ]
            )
        case .shrunk:
            // `0 0 0 1px rgba(113,113,122,.5), 0 10px 24px -12px rgba(0,0,0,.7)`:
            // hard-coded on the web too.
            return PaneLook(
                shadows: [OuterShadow(color: RGBA(0, 0, 0, 0.7), y: 10, blur: 24, spread: -12)],
                rings: [PaneRing(inset: -1, width: 1, color: RGBA(113 / 255, 113 / 255, 122 / 255, 0.5))]
            )
        case .lifted:
            // `0 0 0 1px accent/.55, 0 0 0 3px accent/.1, 0 30px 60px -15px
            // rgba(0,0,0,.75), 0 12px 30px -6px accent/.22`.
            let accent = palette.accent
            return PaneLook(
                shadows: [
                    OuterShadow(color: RGBA(0, 0, 0, 0.75), y: 30, blur: 60, spread: -15),
                    OuterShadow(color: accent.withAlpha(0.22), y: 12, blur: 30, spread: -6),
                ],
                rings: [
                    PaneRing(inset: -3, width: 3, color: accent.withAlpha(0.10)),
                    PaneRing(inset: -1, width: 1, color: accent.withAlpha(0.55)),
                ]
            )
        case .snapped:
            // `0 0 0 1px fg/28%, 0 14px 32px -18px rgba(0,0,0,.6)`.
            return PaneLook(
                shadows: [OuterShadow(color: RGBA(0, 0, 0, 0.6), y: 14, blur: 32, spread: -18)],
                rings: [PaneRing(inset: -1, width: 1, color: palette.headerText.withAlpha(0.28))]
            )
        }
    }

    /// A pane that wants the user, in its state's colour: a 2 px ring inside
    /// the border, a 1 px ring outside it and a glow, all pulsing.
    private static func attention(_ color: RGBA) -> PaneLook {
        PaneLook(
            shadows: [OuterShadow(color: color.withAlpha(0.5), blur: 14, spread: -4)],
            pulse: [OuterShadow(color: color.withAlpha(0.75), blur: 22, spread: -4)],
            rings: [
                // Inside the 1 px border, as an inset shadow paints.
                PaneRing(inset: 1, width: 2, color: color, pulses: true),
                PaneRing(inset: -1, width: 1, color: color.withAlpha(0.55), pulses: true),
            ]
        )
    }
}
