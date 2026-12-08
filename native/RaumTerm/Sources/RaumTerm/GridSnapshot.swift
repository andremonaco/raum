import Foundation

// Contract 1 of `native/PLAN.md`: the grid snapshot the web UI publishes.
//
// Decoding is deliberately lenient. Unknown keys are ignored, every key has a
// default, a value of the wrong type counts as missing, and one malformed pane,
// tab or divider is dropped instead of failing the whole snapshot. The grid
// must keep rendering whatever it can while the web side evolves.

/// A rectangle in layout units (0…10000 on both axes, relative to `bounds`).
struct LayoutRect: Equatable, Decodable {
    var x: Double
    var y: Double
    var w: Double
    var h: Double

    init(x: Double, y: Double, w: Double, h: Double) {
        self.x = x
        self.y = y
        self.w = w
        self.h = h
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        x = c.lenient(Double.self, .x) ?? 0
        y = c.lenient(Double.self, .y) ?? 0
        w = c.lenient(Double.self, .w) ?? 0
        h = c.lenient(Double.self, .h) ?? 0
    }

    private enum CodingKeys: String, CodingKey { case x, y, w, h }
}

/// A rectangle in CSS pixels.
struct CSSRect: Equatable, Decodable {
    var x: Double
    var y: Double
    var width: Double
    var height: Double

    init(x: Double, y: Double, width: Double, height: Double) {
        self.x = x
        self.y = y
        self.width = width
        self.height = height
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        x = c.lenient(Double.self, .x) ?? 0
        y = c.lenient(Double.self, .y) ?? 0
        width = c.lenient(Double.self, .width) ?? 0
        height = c.lenient(Double.self, .height) ?? 0
    }

    private enum CodingKeys: String, CodingKey { case x, y, width, height }
}

/// How to get from the previous snapshot to this one.
struct GridAnimation: Equatable, Decodable {
    /// CSS `--pane-ease` (contract 6), used when `easing` is missing or
    /// malformed.
    static let defaultEasing: [Double] = PaneMotion.defaultEase

    var durationMs: Double
    /// Cubic-bezier control points x1, y1, x2, y2.
    var easing: [Double]

    init(durationMs: Double, easing: [Double] = GridAnimation.defaultEasing) {
        self.durationMs = durationMs
        self.easing = easing.count == 4 ? easing : GridAnimation.defaultEasing
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        // `--pane-move` when missing.
        durationMs = max(0, c.lenient(Double.self, .durationMs) ?? 240)
        let easing = c.lenient([Double].self, .easing) ?? []
        self.easing = easing.count == 4 ? easing : GridAnimation.defaultEasing
    }

    private enum CodingKeys: String, CodingKey { case durationMs, easing }
}

enum AgentState: String {
    case idle, working, waiting, completed, errored
}

struct GridTab: Equatable, Decodable {
    var id: String
    var sessionId: String?
    var label: String
    /// Raw state string; unknown values read as idle (see `agentState`).
    var state: String
    var unread: Bool
    var nativeBody: Bool
    /// Text of the tab's native tooltip (contract 4); nil or empty: none.
    var tooltip: String?
    /// Double-click on the label edits it in place (contract 4).
    var renamable: Bool
    /// Commands the tab's agent suggested (contract 10): each gets a run
    /// button where it shows in the terminal.
    var commands: [GridCommand]

    init(
        id: String,
        sessionId: String? = nil,
        label: String = "",
        state: String = "idle",
        unread: Bool = false,
        nativeBody: Bool = false,
        tooltip: String? = nil,
        renamable: Bool = false,
        commands: [GridCommand] = []
    ) {
        self.id = id
        self.sessionId = sessionId
        self.label = label
        self.state = state
        self.unread = unread
        self.nativeBody = nativeBody
        self.tooltip = tooltip
        self.renamable = renamable
        self.commands = commands
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        guard let id = c.lenient(String.self, .id), !id.isEmpty else {
            throw DecodingError.dataCorruptedError(
                forKey: .id, in: c, debugDescription: "tab without an id")
        }
        self.id = id
        let session = c.lenient(String.self, .sessionId)
        sessionId = (session?.isEmpty ?? true) ? nil : session
        label = c.lenient(String.self, .label) ?? ""
        state = c.lenient(String.self, .state) ?? "idle"
        unread = c.lenient(Bool.self, .unread) ?? false
        nativeBody = c.lenient(Bool.self, .nativeBody) ?? false
        let tip = c.lenient(String.self, .tooltip)
        tooltip = (tip?.isEmpty ?? true) ? nil : tip
        renamable = c.lenient(Bool.self, .renamable) ?? false
        commands = c.lenient(LossyArray<GridCommand>.self, .commands)?.elements ?? []
    }

    var agentState: AgentState { AgentState(rawValue: state) ?? .idle }

    private enum CodingKeys: String, CodingKey {
        case id, sessionId, label, state, unread, nativeBody, tooltip, renamable, commands
    }
}

/// A command a tab's agent suggested (contract 10). The grid looks for its
/// first line in the viewport and draws a run button after it; a press
/// sends `command-press` with `index` (a right-click with `menu`), and the
/// web runs it where the user chose before, or opens the menu of where to
/// run it.
struct GridCommand: Equatable, Decodable {
    /// Its place in the suggestion.
    var index: Int
    /// What the grid looks for: the command's first line.
    var text: String
    /// Its menu is open: the button is drawn pressed.
    var open: Bool
    /// What a click does ("Run in a terminal"), once the user chose where;
    /// nil: a click opens the menu.
    var run: String?

    init(index: Int, text: String, open: Bool = false, run: String? = nil) {
        self.index = index
        self.text = text
        self.open = open
        self.run = run
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        guard let index = c.lenient(Int.self, .index), let text = c.lenient(String.self, .text) else {
            throw DecodingError.dataCorruptedError(
                forKey: .text, in: c, debugDescription: "command without an index or text")
        }
        self.index = index
        self.text = text
        open = c.lenient(Bool.self, .open) ?? false
        run = c.lenient(String.self, .run).flatMap { $0.isEmpty ? nil : $0 }
    }

    private enum CodingKeys: String, CodingKey {
        case index, text, open, run
    }
}

/// A pane's highlight state (contract 4): its session in a review. (Files
/// dragged over a pane are the grid's own, `GridView+FileDrop`; the web's
/// `file-drop` value is gone, contract 9, and reads as none.)
enum PaneHighlight: String, Equatable {
    case reviewLink = "review-link"
}

struct GridPaneUsage: Equatable, Decodable {
    struct Indicator: Equatable, Decodable {
        var percent: Double?
        var tooltip: String
        var warning: Bool?
    }

    var context: Indicator
    var consumption: Indicator
}

struct GridPane: Equatable, Decodable {
    var id: String
    var rect: LayoutRect
    /// "shell" | "claude-code" | "codex" | "opencode" | anything else.
    var kind: String
    var visible: Bool
    var activeTabId: String?
    var tabs: [GridTab]
    /// The header's empty area and its tabs start drags (contract 4).
    var draggable: Bool
    /// Unknown values read as none.
    var highlight: PaneHighlight?
    /// The header shows the review button (contract 5).
    var reviewable: Bool
    var doppelAttribution: String?
    var usage: GridPaneUsage?
    /// The pane just joined the layout (`enteringPaneIds` in `paneMotion.ts`,
    /// contract 6): it plays the entrance when it appears.
    var entering: Bool
    /// A pane of the cross-project spotlight (contract 9): read-only chrome.
    /// The header is the active tab's title alone, with no controls; a press
    /// only focuses the pane (`focus`), and nothing else is reported for it
    /// but its body's context menu and file drops.
    var spotlight: Bool

    init(
        id: String,
        rect: LayoutRect,
        kind: String = "shell",
        visible: Bool = true,
        activeTabId: String? = nil,
        tabs: [GridTab] = [],
        draggable: Bool = false,
        highlight: PaneHighlight? = nil,
        reviewable: Bool = false,
        entering: Bool = false,
        spotlight: Bool = false,
        doppelAttribution: String? = nil,
        usage: GridPaneUsage? = nil
    ) {
        self.id = id
        self.rect = rect
        self.kind = kind
        self.visible = visible
        self.activeTabId = activeTabId
        self.tabs = tabs
        self.draggable = draggable
        self.highlight = highlight
        self.reviewable = reviewable
        self.entering = entering
        self.spotlight = spotlight
        self.doppelAttribution = doppelAttribution
        self.usage = usage
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        guard let id = c.lenient(String.self, .id), !id.isEmpty else {
            throw DecodingError.dataCorruptedError(
                forKey: .id, in: c, debugDescription: "pane without an id")
        }
        self.id = id
        rect = c.lenient(LayoutRect.self, .rect) ?? LayoutRect(x: 0, y: 0, w: 0, h: 0)
        kind = c.lenient(String.self, .kind) ?? "shell"
        visible = c.lenient(Bool.self, .visible) ?? true
        activeTabId = c.lenient(String.self, .activeTabId)
        // A repeated tab id keeps its first tab: the header keys its tab
        // views by id.
        tabs = (c.lenient(LossyArray<GridTab>.self, .tabs)?.elements ?? []).uniqued(by: \.id)
        draggable = c.lenient(Bool.self, .draggable) ?? false
        highlight = c.lenient(String.self, .highlight).flatMap(PaneHighlight.init)
        reviewable = c.lenient(Bool.self, .reviewable) ?? false
        entering = c.lenient(Bool.self, .entering) ?? false
        spotlight = c.lenient(Bool.self, .spotlight) ?? false
        doppelAttribution = c.lenient(String.self, .doppelAttribution)
        usage = c.lenient(GridPaneUsage.self, .usage)
    }

    /// The active tab, or the first one when `activeTabId` names none.
    var activeTab: GridTab? {
        tabs.first(where: { $0.id == activeTabId }) ?? tabs.first
    }

    private enum CodingKeys: String, CodingKey {
        case id, rect, kind, visible, activeTabId, tabs, draggable, highlight, reviewable, entering, spotlight
        case doppelAttribution, usage
    }
}

enum DividerOrientation: String, Equatable {
    /// The line is vertical; it moves left and right.
    case vertical
    /// The line is horizontal; it moves up and down.
    case horizontal
}

struct GridDivider: Equatable, Decodable {
    var id: String
    var orientation: DividerOrientation
    /// Split span and center, in layout units.
    var rect: LayoutRect
    var path: [Int]
    var index: Int

    var position: Double {
        orientation == .vertical ? rect.x + rect.w / 2 : rect.y + rect.h / 2
    }

    init(
        id: String,
        orientation: DividerOrientation,
        rect: LayoutRect,
        path: [Int] = [],
        index: Int = 0
    ) {
        self.id = id
        self.orientation = orientation
        self.rect = rect
        self.path = path
        self.index = index
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        guard let id = c.lenient(String.self, .id), !id.isEmpty else {
            throw DecodingError.dataCorruptedError(
                forKey: .id, in: c, debugDescription: "divider without an id")
        }
        self.id = id
        rect = c.lenient(LayoutRect.self, .rect) ?? LayoutRect(x: 0, y: 0, w: 0, h: 0)
        // Without an orientation, the long side of the hit area tells it.
        orientation = c.lenient(String.self, .orientation).flatMap(DividerOrientation.init)
            ?? (rect.h >= rect.w ? .vertical : .horizontal)
        path = c.lenient([Int].self, .path) ?? []
        index = c.lenient(Int.self, .index) ?? 0
    }

    private enum CodingKeys: String, CodingKey {
        case id, orientation, rect, path, index
    }
}

/// `theme` as sent. Every key is optional; `GridPalette` resolves fallbacks.
struct GridThemeSpec: Equatable, Decodable {
    var colors: [String: String] = [:]
    var numbers: [String: Double] = [:]
    var chromeFontFamily: String?
    var terminal: Appearance?
    /// `motion` (contract 6): the web's motion timings.
    var motion: GridMotionSpec?

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: AnyKey.self)
        for key in c.allKeys {
            switch key.stringValue {
            case "terminal":
                terminal = c.lenient(Appearance.self, key)
            case "motion":
                motion = c.lenient(GridMotionSpec.self, key)
            case "chromeFontFamily":
                chromeFontFamily = c.lenient(String.self, key)
            default:
                if let string = c.lenient(String.self, key) {
                    colors[key.stringValue] = string
                } else if let number = c.lenient(Double.self, key) {
                    numbers[key.stringValue] = number
                }
            }
        }
    }
}

/// `theme.motion` (contract 6): the web's pane motions, each `{ durationMs,
/// easing, delayMs? }`, read from the live CSS. An entry that is absent from
/// a present object does not run (reduced motion: the end state at once).
struct GridMotionSpec: Equatable, Decodable {
    struct Timing: Equatable, Decodable {
        var durationMs: Double
        var easing: [Double]
        var delayMs: Double
        /// `dragShrink`'s and `enter`'s `scale`, when sent.
        var scale: Double?
        /// `enter`'s starting `opacity`, when sent.
        var opacity: Double?

        init(
            durationMs: Double, easing: [Double], delayMs: Double = 0, scale: Double? = nil, opacity: Double? = nil
        ) {
            self.durationMs = durationMs
            self.easing = easing
            self.delayMs = delayMs
            self.scale = scale
            self.opacity = opacity
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: AnyKey.self)
            func number(_ name: String) -> Double? {
                AnyKey(stringValue: name).flatMap { c.lenient(Double.self, $0) }.flatMap { $0.isFinite ? $0 : nil }
            }
            durationMs = max(0, number("durationMs") ?? 0)
            let easing = AnyKey(stringValue: "easing").flatMap { c.lenient([Double].self, $0) } ?? []
            self.easing = easing.count == 4 ? easing : PaneMotion.defaultEase
            delayMs = max(0, number("delayMs") ?? 0)
            scale = number("scale").flatMap { $0 > 0 && $0 <= 2 ? $0 : nil }
            opacity = number("opacity").flatMap { $0 >= 0 && $0 <= 1 ? $0 : nil }
        }

        var timing: MotionTiming { MotionTiming(duration: durationMs / 1000, curve: CubicBezier(easing)) }
    }

    /// `move`, `zoom`, `dragReflow`, `dragShrink`, `enter`, `border`,
    /// `shadow`, `dim`, `controls`, `overlay`.
    var timings: [String: Timing] = [:]
    /// `maximizeSiblings.out` / `.in` / `.scale`.
    var siblingsOut: Timing?
    var siblingsIn: Timing?
    var siblingsScale: Double?

    init(
        timings: [String: Timing] = [:], siblingsOut: Timing? = nil, siblingsIn: Timing? = nil,
        siblingsScale: Double? = nil
    ) {
        self.timings = timings
        self.siblingsOut = siblingsOut
        self.siblingsIn = siblingsIn
        self.siblingsScale = siblingsScale
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: AnyKey.self)
        for key in c.allKeys {
            if key.stringValue == "maximizeSiblings" {
                guard let siblings = try? c.nestedContainer(keyedBy: AnyKey.self, forKey: key) else { continue }
                siblingsOut = AnyKey(stringValue: "out").flatMap { siblings.lenient(Timing.self, $0) }
                siblingsIn = AnyKey(stringValue: "in").flatMap { siblings.lenient(Timing.self, $0) }
                siblingsScale = AnyKey(stringValue: "scale").flatMap { siblings.lenient(Double.self, $0) }
                    .flatMap { $0.isFinite && $0 > 0 && $0 <= 2 ? $0 : nil }
            } else if let timing = c.lenient(Timing.self, key) {
                timings[key.stringValue] = timing
            }
        }
    }
}

/// A drag preview the snapshot shows (contract 5): every pane's `rect` is its
/// place in the previewed layout, the dragged pane's its landing.
struct GridDragPreview: Equatable, Decodable {
    /// The pane being dragged (for a tab drag, the tab's pane).
    var source: String
    /// A tab drag's landing: the rect, layout units, of the pane the tab
    /// would become (not in `panes`). Optional; the grid can derive it.
    var landing: LayoutRect?

    init(source: String, landing: LayoutRect? = nil) {
        self.source = source
        self.landing = landing
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        guard let source = c.lenient(String.self, .source), !source.isEmpty else {
            throw DecodingError.dataCorruptedError(
                forKey: .source, in: c, debugDescription: "drag preview without a source")
        }
        self.source = source
        landing = c.lenient(LayoutRect.self, .landing)
    }

    private enum CodingKeys: String, CodingKey { case source, landing }
}

struct GridSnapshot: Equatable, Decodable {
    /// The grid canvas in CSS pixels from the top-left of the window content.
    var bounds: CSSRect
    var gap: Double
    var maximized: String?
    var focused: String?
    var animate: GridAnimation?
    var panes: [GridPane]
    var dividers: [GridDivider]
    var theme: GridThemeSpec
    /// Panes accept pane and tab drops (contract 4).
    var dropTargets: Bool
    /// A drag preview is showing (contract 5); nil: the real layout.
    var drag: GridDragPreview?

    init(
        bounds: CSSRect,
        gap: Double = 6,
        maximized: String? = nil,
        focused: String? = nil,
        animate: GridAnimation? = nil,
        panes: [GridPane] = [],
        dividers: [GridDivider] = [],
        theme: GridThemeSpec = GridThemeSpec(),
        dropTargets: Bool = false,
        drag: GridDragPreview? = nil
    ) {
        self.bounds = bounds
        self.gap = gap
        self.maximized = maximized
        self.focused = focused
        self.animate = animate
        self.panes = panes
        self.dividers = dividers
        self.theme = theme
        self.dropTargets = dropTargets
        self.drag = drag
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        bounds = c.lenient(CSSRect.self, .bounds) ?? CSSRect(x: 0, y: 0, width: 0, height: 0)
        gap = max(0, c.lenient(Double.self, .gap) ?? 6)
        maximized = c.lenient(String.self, .maximized)
        focused = c.lenient(String.self, .focused)
        animate = c.lenient(GridAnimation.self, .animate)
        // A repeated pane id keeps its first pane, as the grid draws it.
        panes = (c.lenient(LossyArray<GridPane>.self, .panes)?.elements ?? []).uniqued(by: \.id)
        dividers = c.lenient(LossyArray<GridDivider>.self, .dividers)?.elements ?? []
        theme = c.lenient(GridThemeSpec.self, .theme) ?? GridThemeSpec()
        dropTargets = c.lenient(Bool.self, .dropTargets) ?? false
        drag = c.lenient(GridDragPreview.self, .drag)
    }

    static func decode(_ data: Data) -> GridSnapshot? {
        try? JSONDecoder().decode(GridSnapshot.self, from: data)
    }

    static func decode(_ json: String) -> GridSnapshot? {
        guard let data = json.data(using: .utf8) else { return nil }
        return decode(data)
    }

    /// The maximized pane id, only if that pane exists and is visible.
    var effectiveMaximized: String? {
        guard let maximized,
              panes.contains(where: { $0.id == maximized && $0.visible })
        else { return nil }
        return maximized
    }

    /// Whether `pane` is drawn: visible, and not hidden behind a maximized one.
    func isShown(_ pane: GridPane) -> Bool {
        guard pane.visible else { return false }
        guard let maximized = effectiveMaximized else { return true }
        return pane.id == maximized
    }

    /// The focused pane id, only if that pane is drawn.
    var effectiveFocused: String? {
        guard let focused, let pane = panes.first(where: { $0.id == focused }),
              isShown(pane)
        else { return nil }
        return focused
    }

    /// Sessions of native-body tabs, the ones this snapshot shows natively.
    var nativeSessionIds: Set<String> {
        var ids = Set<String>()
        for pane in panes {
            for tab in pane.tabs where tab.nativeBody {
                if let session = tab.sessionId { ids.insert(session) }
            }
        }
        return ids
    }

    private enum CodingKeys: String, CodingKey {
        case bounds, gap, maximized, focused, animate, panes, dividers, theme, dropTargets, drag
    }
}

/// An array that drops elements which fail to decode instead of failing.
struct LossyArray<Element: Decodable>: Decodable {
    var elements: [Element]

    init(from decoder: Decoder) throws {
        var container = try decoder.unkeyedContainer()
        var elements: [Element] = []
        while !container.isAtEnd {
            if let element = try? container.decode(Element.self) {
                elements.append(element)
            } else {
                // Step over the malformed element.
                _ = try? container.decode(Discard.self)
            }
        }
        self.elements = elements
    }

    private struct Discard: Decodable {
        init(from _: Decoder) throws {}
    }
}

extension Array {
    /// The elements in order, each `key` only at its first occurrence.
    func uniqued(by key: (Element) -> String) -> [Element] {
        var seen = Set<String>()
        return filter { seen.insert(key($0)).inserted }
    }
}

struct AnyKey: CodingKey {
    var stringValue: String
    var intValue: Int?

    init?(stringValue: String) {
        self.stringValue = stringValue
        intValue = nil
    }

    init?(intValue: Int) {
        stringValue = String(intValue)
        self.intValue = intValue
    }
}
