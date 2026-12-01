import Foundation

/// The snapshot's `theme`, with every fallback resolved. Pure: tests build it
/// from a `GridThemeSpec` without AppKit.
///
/// The names follow `native/PLAN.md`; the comment on each says which web
/// token it stands for. Defaults (used only when a key is missing or
/// unparsable) are the web's `raum-default-dark` values so a partial theme
/// still reads correctly.
struct GridPalette: Equatable {
    // Frame
    var canvas: RGBA // --background: behind the panes (the grid does not paint it)
    var pane: RGBA // --terminal-bg: body fill behind a native terminal
    var border: RGBA // --border
    var borderFocused: RGBA // inner ring of the focused pane
    // Header
    var header: RGBA // --surface-raised
    var headerBorder: RGBA // --border-subtle
    var headerFocused: RGBA // --foreground (luminance inversion)
    var headerText: RGBA // --foreground
    var headerTextMuted: RGBA // --foreground-subtle
    var headerTextFocused: RGBA // --background on the inverted header
    var headerTextMutedFocused: RGBA // chrome buttons on the inverted header
    var tabTextFocused: RGBA // inactive tab text on the inverted header
    // Tabs
    var tabActive: RGBA // --selected
    var tabIdle: RGBA // --hover
    var tabHover: RGBA // --active
    var tabActiveFocused: RGBA
    var tabIdleFocused: RGBA
    var tabHoverFocused: RGBA
    // States and accents
    var accent: RGBA // rgb(var(--accent-split))
    var stateWorking: RGBA
    var stateWaiting: RGBA // --warning
    var stateCompleted: RGBA // --success
    var stateErrored: RGBA // --destructive
    var danger: RGBA // --destructive
    var dividerIdle: RGBA
    /// `--project-accent` (falls back to `--foreground`, as the CSS does):
    /// the file-drop target's ring and glow.
    var projectAccent: RGBA
    // Metrics
    var radius: Double // --pane-radius
    var headerHeight: Double // frame top edge → body top edge
    var headerDimOpacity: Double
    var chromeFontFamily: String
    var chromeFontSize: Double // tab label size

    init(_ spec: GridThemeSpec) {
        func color(_ key: String) -> RGBA? {
            spec.colors[key].flatMap(RGBA.init(css:))
        }
        func number(_ key: String) -> Double? {
            spec.numbers[key].flatMap { $0.isFinite ? $0 : nil }
        }

        let foreground = RGBA(0.982, 0.982, 0.982) // oklch(0.985 0 0)
        let background = RGBA(0x14 / 255.0, 0x14 / 255.0, 0x18 / 255.0)

        canvas = color("canvas") ?? background
        pane = color("pane") ?? background
        border = color("border") ?? foreground.withAlpha(0.10).over(canvas)
        headerText = color("headerText") ?? foreground
        headerTextMuted = color("headerTextMuted") ?? headerText.withAlpha(0.65)
        borderFocused = color("borderFocused") ?? headerText.withAlpha(0.26)

        header = color("header") ?? pane
        headerBorder = color("headerBorder") ?? border
        headerFocused = color("headerFocused") ?? headerText
        // `headerFocusedText` / `divider`: earlier spellings of the same keys.
        headerTextFocused = color("headerTextFocused") ?? color("headerFocusedText") ?? canvas
        headerTextMutedFocused = color("headerTextMutedFocused")
            ?? headerTextFocused.mixed(with: headerFocused, weight: 0.58)
        tabTextFocused = color("tabTextFocused")
            ?? headerTextFocused.mixed(with: headerFocused, weight: 0.72)

        tabHover = color("tabHover") ?? headerText.withAlpha(0.12)
        tabActive = color("tabActive") ?? headerText.withAlpha(0.16)
        tabIdle = color("tabIdle") ?? tabHover
        tabActiveFocused = color("tabActiveFocused") ?? headerTextFocused.withAlpha(0.20)
        tabIdleFocused = color("tabIdleFocused") ?? headerTextFocused.withAlpha(0.08)
        tabHoverFocused = color("tabHoverFocused") ?? headerTextFocused.withAlpha(0.14)

        accent = color("accent") ?? RGBA(56 / 255.0, 189 / 255.0, 248 / 255.0)
        stateWorking = color("stateWorking") ?? accent
        stateWaiting = color("stateWaiting") ?? RGBA(0xEA / 255.0, 0xB3 / 255.0, 0x08 / 255.0)
        stateCompleted = color("stateCompleted") ?? RGBA(0x22 / 255.0, 0xC5 / 255.0, 0x5E / 255.0)
        stateErrored = color("stateErrored") ?? RGBA(0.94, 0.36, 0.33)
        danger = color("danger") ?? stateErrored
        dividerIdle = color("dividerIdle") ?? color("divider") ?? headerTextMuted
        projectAccent = color("projectAccent") ?? headerText

        radius = max(0, number("radius") ?? 12)
        headerHeight = max(2, number("headerHeight") ?? 33)
        headerDimOpacity = min(max(number("headerDimOpacity") ?? 0.62, 0), 1)
        let family = spec.chromeFontFamily?.trimmingCharacters(in: .whitespaces) ?? ""
        chromeFontFamily = family.isEmpty ? "JetBrains Mono" : family
        chromeFontSize = max(1, number("chromeFontSize") ?? 10)
    }

    /// Top stop of the header's vertical sheen (CSS: 92 % header, 8 % black).
    var headerSheenTop: RGBA { header.mixed(with: .black, weight: 0.92) }

    /// The hairline under the inverted header (CSS: 40 % foreground into
    /// background).
    var headerBorderFocused: RGBA { headerFocused.mixed(with: headerTextFocused, weight: 0.40) }

    /// A review-linked pane's header (`.pane-review-linked .pane-drag-handle`:
    /// 5 % foreground over what lies under the transparent web chrome, the
    /// canvas).
    var headerReviewLinked: RGBA { headerText.withAlpha(0.05).over(canvas) }
}

/// Colors of one tab, at rest and hovered. Pure, from `GridPalette`.
struct TabColors: Equatable {
    var background: RGBA
    var hoverBackground: RGBA
    var text: RGBA
    var hoverText: RGBA

    /// Mirrors `tab-item.tsx` plus the `.pane-selected` overrides in
    /// `styles.css`: on the focused (inverted) header every tab takes the
    /// inverted text color, and only plain idle tabs take the inverted chip.
    static func resolve(
        _ palette: GridPalette,
        isActive: Bool,
        state: AgentState,
        unread: Bool,
        focusedHeader: Bool
    ) -> TabColors {
        let waiting = state == .waiting
        let unreadCompleted = state == .completed && unread
        if focusedHeader {
            if isActive {
                return TabColors(
                    background: palette.tabActiveFocused,
                    hoverBackground: palette.tabActiveFocused,
                    text: palette.headerTextFocused,
                    hoverText: palette.headerTextFocused
                )
            }
            let rest: RGBA = if waiting {
                palette.stateWaiting.withAlpha(0.15)
            } else if unreadCompleted {
                palette.stateCompleted.withAlpha(0.15)
            } else {
                palette.tabIdleFocused
            }
            return TabColors(
                background: rest,
                hoverBackground: palette.tabHoverFocused,
                text: palette.tabTextFocused,
                hoverText: palette.headerTextFocused
            )
        }
        if isActive {
            let text: RGBA = if waiting {
                palette.stateWaiting
            } else if unreadCompleted {
                palette.stateCompleted
            } else {
                palette.headerText
            }
            return TabColors(
                background: palette.tabActive, hoverBackground: palette.tabActive,
                text: text, hoverText: text
            )
        }
        if waiting {
            return TabColors(
                background: palette.stateWaiting.withAlpha(0.15),
                hoverBackground: palette.stateWaiting.withAlpha(0.25),
                text: palette.stateWaiting, hoverText: palette.stateWaiting
            )
        }
        if unreadCompleted {
            return TabColors(
                background: palette.stateCompleted.withAlpha(0.15),
                hoverBackground: palette.stateCompleted.withAlpha(0.25),
                text: palette.stateCompleted, hoverText: palette.stateCompleted
            )
        }
        return TabColors(
            background: palette.tabIdle, hoverBackground: palette.tabHover,
            text: palette.headerTextMuted, hoverText: palette.headerText
        )
    }
}

/// Colors of a header button (`+`, minimize, maximize, close). Pure.
struct ButtonColors: Equatable {
    var glyph: RGBA
    var hoverGlyph: RGBA
    var hoverBackground: RGBA

    static func resolve(_ palette: GridPalette, danger: Bool, focusedHeader: Bool) -> ButtonColors {
        if focusedHeader {
            return ButtonColors(
                glyph: palette.headerTextMutedFocused,
                hoverGlyph: palette.headerTextFocused,
                hoverBackground: palette.tabHoverFocused
            )
        }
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
