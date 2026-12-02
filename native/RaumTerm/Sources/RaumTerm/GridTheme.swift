import Foundation

/// The snapshot's `theme`, with every fallback resolved. Pure: tests build it
/// from a `GridThemeSpec` without AppKit.
///
/// The names follow `native/PLAN.md`; the comment on each says which web
/// token it stands for. Defaults (used only when a key is missing or
/// unparsable) are the web's `raum-default-dark` values so a partial theme
/// still reads correctly.
///
/// The pane design is `dev`'s (contract 6): a pane is one flat sheet of
/// `--terminal-bg` — header and body alike, no title bar, no divider line —
/// floating on the app canvas with a hairline edge and a soft shadow. Focus
/// is elevation (a firmer edge, a deeper shadow), never colour; unfocused
/// panes recede to 60 %.
struct GridPalette: Equatable {
    // Frame
    var canvas: RGBA // --app-canvas: what the panes float on
    var pane: RGBA // --terminal-bg: the whole sheet (header and body)
    var border: RGBA // --pane-border over the canvas
    var borderFocused: RGBA // --pane-border-focus over the canvas
    /// `--pane-shadow`, `--pane-shadow-focus`, `--pane-shadow-lift`.
    var paneShadow: [OuterShadow]
    var paneShadowFocused: [OuterShadow]
    var paneShadowLift: [OuterShadow]
    // Header
    var headerText: RGBA // --foreground
    var headerTextMuted: RGBA // --foreground-subtle
    // Tabs (chips over the sheet)
    var tabActive: RGBA // --selected
    var tabIdle: RGBA // --hover
    var tabHover: RGBA // --active
    // States and accents
    var accent: RGBA // rgb(var(--accent-split))
    var stateWaiting: RGBA // --warning
    var stateCompleted: RGBA // --success
    var danger: RGBA // --destructive
    /// `--project-accent` (falls back to `--foreground`, as the CSS does):
    /// the file-drop target's ring and glow.
    var projectAccent: RGBA
    // Metrics
    var radius: Double // --pane-radius
    var headerHeight: Double // frame top edge → body top edge
    /// Opacity of an unfocused pane's header, and of its body, while some
    /// pane is focused (`bodyDimOpacity`, contract 6).
    var headerDimOpacity: Double
    var bodyDimOpacity: Double
    /// The header controls' opacity at rest (contract 6).
    var headerControlsOpacity: Double
    /// The terminal body's inset from the frame's left, right and bottom
    /// edges (contract 6: 2; the 1 px between border and body is canvas).
    var bodyInset: Double
    /// A review-linked pane's header, and while a linked pane is hovered.
    var headerReviewLinked: RGBA
    var headerReviewHovered: RGBA
    var chromeFontFamily: String
    var chromeFontSize: Double // tab label size
    /// `--pane-ease`, `--pane-move`, `--pane-zoom`.
    var motion: PaneMotion

    /// `--pane-shadow` etc. of `raum-default-dark`.
    static let defaultPaneShadow = "0 1px 2px rgb(0 0 0 / 0.5), 0 6px 14px -8px rgb(0 0 0 / 0.6)"
    static let defaultPaneShadowFocused = "0 2px 4px rgb(0 0 0 / 0.5), 0 12px 24px -10px rgb(0 0 0 / 0.75)"
    static let defaultPaneShadowLift = "0 4px 10px rgb(0 0 0 / 0.4), 0 28px 56px -18px rgb(0 0 0 / 0.7)"

    init(_ spec: GridThemeSpec) {
        func color(_ key: String) -> RGBA? {
            spec.colors[key].flatMap(RGBA.init(css:))
        }
        func number(_ key: String) -> Double? {
            spec.numbers[key].flatMap { $0.isFinite ? $0 : nil }
        }
        func shadows(_ key: String, _ fallback: String) -> [OuterShadow] {
            spec.colors[key].flatMap(OuterShadow.parseList) ?? OuterShadow.parseList(fallback) ?? []
        }

        let foreground = RGBA(0.982, 0.982, 0.982) // oklch(0.985 0 0)
        let background = RGBA(0x14 / 255.0, 0x14 / 255.0, 0x18 / 255.0)

        // `--app-canvas: color-mix(in oklab, var(--background) 68%, #000)`.
        canvas = color("canvas") ?? background.mixed(with: .black, weight: 0.68)
        pane = color("pane") ?? background
        headerText = color("headerText") ?? foreground
        headerTextMuted = color("headerTextMuted") ?? headerText.withAlpha(0.65)
        // `--pane-border` (11 %) and `--pane-border-focus` (24 %) of the
        // foreground, over the canvas they sit on.
        border = color("border") ?? headerText.withAlpha(0.11).over(canvas)
        borderFocused = color("borderFocused") ?? headerText.withAlpha(0.24).over(canvas)
        paneShadow = shadows("paneShadow", GridPalette.defaultPaneShadow)
        paneShadowFocused = shadows("paneShadowFocused", GridPalette.defaultPaneShadowFocused)
        paneShadowLift = shadows("paneShadowLift", GridPalette.defaultPaneShadowLift)

        tabHover = color("tabHover") ?? headerText.withAlpha(0.12)
        tabActive = color("tabActive") ?? headerText.withAlpha(0.16)
        tabIdle = color("tabIdle") ?? headerText.withAlpha(0.06)

        accent = color("accent") ?? RGBA(56 / 255.0, 189 / 255.0, 248 / 255.0)
        stateWaiting = color("stateWaiting") ?? RGBA(0xEA / 255.0, 0xB3 / 255.0, 0x08 / 255.0)
        stateCompleted = color("stateCompleted") ?? RGBA(0x22 / 255.0, 0xC5 / 255.0, 0x5E / 255.0)
        danger = color("danger") ?? RGBA(0.94, 0.36, 0.33)
        projectAccent = color("projectAccent") ?? headerText

        radius = max(0, number("radius") ?? 12)
        headerHeight = max(2, number("headerHeight") ?? 33)
        headerDimOpacity = min(max(number("headerDimOpacity") ?? 0.6, 0), 1)
        bodyDimOpacity = min(max(number("bodyDimOpacity") ?? headerDimOpacity, 0), 1)
        headerControlsOpacity = min(max(number("headerControlsOpacity") ?? 0.45, 0), 1)
        bodyInset = min(max(number("bodyInset") ?? 2, 0), 8)
        // `color-mix(in oklab, var(--foreground) 3% | 7%, var(--terminal-bg))`.
        headerReviewLinked = color("headerReviewLink") ?? headerText.mixed(with: pane, weight: 0.03)
        headerReviewHovered = color("headerReviewLinkHover") ?? headerText.mixed(with: pane, weight: 0.07)
        let family = spec.chromeFontFamily?.trimmingCharacters(in: .whitespaces) ?? ""
        chromeFontFamily = family.isEmpty ? "JetBrains Mono" : family
        chromeFontSize = max(1, number("chromeFontSize") ?? 11)

        // The `motion` object (what it leaves out does not run); without
        // one, `styles.css`'s values.
        motion = spec.motion.map(PaneMotion.init(spec:)) ?? .standard
    }
}

/// Colors of one tab, at rest and hovered. Pure, from `GridPalette`.
struct TabColors: Equatable {
    var background: RGBA
    var hoverBackground: RGBA
    var text: RGBA
    var hoverText: RGBA

    /// The text tone carries the tab's state on every tab; chips only tell tabs apart, so a pane's only tab (`solo`) is a
    /// plain title on the sheet, with no chip.
    static func resolve(
        _ palette: GridPalette,
        isActive: Bool,
        state: AgentState,
        unread: Bool,
        solo: Bool = false
    ) -> TabColors {
        let waiting = state == .waiting
        let unreadCompleted = state == .completed && unread
        let text: RGBA = if waiting {
            palette.stateWaiting
        } else if unreadCompleted {
            palette.stateCompleted
        } else {
            isActive ? palette.headerText : palette.headerTextMuted
        }
        // Only a plain inactive tab brightens its text on hover.
        let hoverText = !isActive && !waiting && !unreadCompleted ? palette.headerText : text
        if solo {
            return TabColors(background: .clear, hoverBackground: .clear, text: text, hoverText: hoverText)
        }
        if isActive {
            return TabColors(
                background: palette.tabActive, hoverBackground: palette.tabActive, text: text, hoverText: hoverText)
        }
        if waiting {
            return TabColors(
                background: palette.stateWaiting.withAlpha(0.15),
                hoverBackground: palette.stateWaiting.withAlpha(0.25),
                text: text, hoverText: hoverText
            )
        }
        if unreadCompleted {
            return TabColors(
                background: palette.stateCompleted.withAlpha(0.15),
                hoverBackground: palette.stateCompleted.withAlpha(0.25),
                text: text, hoverText: hoverText
            )
        }
        return TabColors(
            background: palette.tabIdle, hoverBackground: palette.tabHover, text: text, hoverText: hoverText)
    }
}

/// Colors of a header button (`+`, minimize, maximize, close). Pure.
struct ButtonColors: Equatable {
    var glyph: RGBA
    var hoverGlyph: RGBA
    var hoverBackground: RGBA

    static func resolve(_ palette: GridPalette, danger: Bool) -> ButtonColors {
        if danger {
            return ButtonColors(
                glyph: palette.headerTextMuted,
                hoverGlyph: palette.danger,
                hoverBackground: palette.danger.withAlpha(0.15)
            )
        }
        return ButtonColors(
            glyph: palette.headerTextMuted,
            hoverGlyph: palette.headerText,
            hoverBackground: palette.tabIdle
        )
    }
}
