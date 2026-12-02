import Foundation

// Contract 7 of `native/PLAN.md`: what a native terminal does besides
// drawing — keys by pane kind, search, actions, scroll state, links and
// copy-on-select — as plain logic, apart from AppKit and Ghostty so it can be
// tested on its own. The views and the terminal (`GridTerminalView.swift`,
// `GridTerminals.swift`) apply it.

// MARK: - Pane kinds

/// What a pane runs, as far as its terminal's keys care (snapshot `kind`).
enum TerminalKind: Equatable {
    case shell, claudeCode, codex, opencode, other

    init(_ kind: String) {
        switch kind {
        case "shell": self = .shell
        case "claude-code": self = .claudeCode
        case "codex": self = .codex
        case "opencode": self = .opencode
        default: self = .other
        }
    }

    /// A harness pane: it gets the agent-only key rewrites (Shift+Enter,
    /// image paste). Shells and anything unknown keep Ghostty's keys.
    var isAgent: Bool {
        switch self {
        case .claudeCode, .codex, .opencode: true
        case .shell, .other: false
        }
    }
}

// MARK: - Keys

/// A key press as the rules see it.
struct KeyChord: Equatable {
    var keyCode: UInt16
    /// `charactersIgnoringModifiers`, lower-cased (layout-aware, like the
    /// existing Command-chord rules).
    var character: String = ""
    var shift = false
    var control = false
    var option = false
    var command = false
}

/// What the clipboard would give a paste.
enum ClipboardContent: Equatable {
    /// Text or URLs (a copied file pastes as its path): Ghostty's own paste.
    case text
    /// Image data and nothing a paste could type (a screenshot).
    case imageOnly
    case empty
}

/// The key table of native terminals, by pane kind (contract 7). What
/// Ghostty can express is a keybind in the shared configuration
/// (`naturalEditing`); what depends on the pane's kind is rewritten by the
/// grid's event monitor before Ghostty sees the key (`rewrite`).
enum TerminalKeys {
    static let returnKeyCode: UInt16 = 36
    static let keypadEnterKeyCode: UInt16 = 76

    /// Shift+Enter for a harness, the newline its prompt reads: Codex the
    /// kitty CSI-u form `ESC [ 13 ; 2 u`, Claude Code and OpenCode iTerm2's
    /// `ESC CR`.
    /// Nil keeps Ghostty's encoding (shells, unknown kinds).
    static func shiftEnter(for kind: TerminalKind) -> [UInt8]? {
        switch kind {
        case .codex: Array("\u{1b}[13;2u".utf8)
        case .claudeCode, .opencode: [0x1B, 0x0D]
        case .shell, .other: nil
        }
    }

    /// Ctrl+V: a harness reads an image off the OS clipboard itself.
    static let imagePaste: [UInt8] = [0x16]

    /// The bytes a key press becomes in a terminal of `kind` instead of
    /// going to Ghostty, or nil when Ghostty handles it. `clipboard` is read
    /// only for Cmd+V in a harness pane.
    static func rewrite(
        _ chord: KeyChord,
        kind: TerminalKind,
        clipboard: () -> ClipboardContent
    ) -> [UInt8]? {
        guard kind.isAgent else { return nil }
        let isEnter = chord.keyCode == returnKeyCode || chord.keyCode == keypadEnterKeyCode
        if isEnter, chord.shift, !chord.control, !chord.option, !chord.command {
            return shiftEnter(for: kind)
        }
        if chord.command, !chord.shift, !chord.control, !chord.option, chord.character == "v",
           clipboard() == .imageOnly
        {
            return imagePaste
        }
        return nil
    }

    /// One macOS editing chord: its Ghostty trigger, the bytes it sends, and
    /// whether Ghostty 1.3.1 already binds it to those bytes by default
    /// (checked by `ghostty_config_trigger` in the tests).
    struct EditingChord: Equatable {
        var trigger: String
        var bytes: [UInt8]
        var ghosttyDefault: Bool
    }

    /// The macOS editing chords: Option + key moves and deletes by word,
    /// Command + key by line. Only an exact modifier matches (Ghostty
    /// matches a trigger's modifiers exactly).
    static let naturalEditing: [EditingChord] = [
        EditingChord(trigger: "alt+arrow_left", bytes: [0x1B, 0x62], ghosttyDefault: true), // ESC b
        EditingChord(trigger: "alt+arrow_right", bytes: [0x1B, 0x66], ghosttyDefault: true), // ESC f
        EditingChord(trigger: "alt+backspace", bytes: [0x1B, 0x7F], ghosttyDefault: false), // ESC DEL
        EditingChord(trigger: "alt+delete", bytes: [0x1B, 0x64], ghosttyDefault: false), // ESC d
        EditingChord(trigger: "super+arrow_left", bytes: [0x01], ghosttyDefault: true), // C-a
        EditingChord(trigger: "super+arrow_right", bytes: [0x05], ghosttyDefault: true), // C-e
        EditingChord(trigger: "super+backspace", bytes: [0x15], ghosttyDefault: true), // C-u
    ]

    /// Ghostty's `text:` action for `bytes` (Zig string escapes, every byte
    /// spelled out so no escape runs into the next character).
    static func textAction(_ bytes: [UInt8]) -> String {
        "text:" + bytes.map { String(format: "\\x%02x", $0) }.joined()
    }

    /// The `keybind` values for the editing chords. Bound explicitly, also
    /// those Ghostty has by default, so the bytes do not depend on Ghostty's
    /// defaults staying what they are.
    static var keybinds: [String] {
        naturalEditing.map { "\($0.trigger)=\(textAction($0.bytes))" }
    }
}

// MARK: - Scrollback

/// How much a native terminal keeps at first (Ghostty's `scrollback-limit`,
/// in bytes of page memory): 32 MiB, ~22,000 rows at 117 columns and ~10,600
/// at 250 (a row costs ~12.66 bytes per column, measured). That holds the
/// 10,000-row seed the backend starts a terminal with, and live output beyond
/// it evicts the oldest rows, which stay in tmux and come back when the user
/// scrolls to the top (contract 8). A terminal the user digs into gets a
/// larger surface for as long as it needs one (`ScrollbackTiers`). Memory is
/// allocated as rows arrive and freed by a reset or teardown, so this is a
/// cap, not a reservation.
enum TerminalScrollback {
    static let limitBytes = ScrollbackTiers.base
}

// MARK: - Search

/// `raum_grid_search`'s `direction`: 0 starts at the newest match, 1 steps
/// to the next (older) one, -1 to the previous (newer) one.
enum SearchStep: Equatable {
    case start, older, newer

    init(direction: Int32) {
        if direction > 0 {
            self = .older
        } else if direction < 0 {
            self = .newer
        } else {
            self = .start
        }
    }
}

/// One terminal's search as Ghostty 1.3.1 runs it, mirrored so the grid can
/// report `total` and `index` (the package does not forward Ghostty's own
/// search-total and search-selected actions).
///
/// Ghostty's rules, read from its `ScreenSearch.selectNext` / `selectPrev`:
/// matches are ordered newest (index 0, bottom-most) to oldest; with nothing
/// selected, `next` selects the newest and `previous` the oldest; with a
/// selection, `next` moves one older and `previous` one newer, and neither
/// wraps around. Selecting scrolls the match into view. The grid wraps
/// itself (`SearchMove.wrap`): a step past either end starts Ghostty's search
/// again and selects the other end.
struct SearchState: Equatable {
    private(set) var query: String
    private(set) var total: Int
    /// The selected match, 0 = newest; -1 when none is.
    private(set) var index: Int
    /// Whether the terminal's text could be read to count matches. Without
    /// it the search still highlights and steps (Ghostty does both), but
    /// reports no count: `total` 0, `index` -1.
    private(set) var counted: Bool

    /// A search just started (`search:<query>`), nothing selected yet.
    /// `total` nil: the matches cannot be counted.
    init(query: String, total: Int?) {
        self.query = query
        self.total = max(0, total ?? 0)
        counted = total != nil
        index = -1
    }

    /// Step to the newest match (`start`), an older or a newer one. Returns
    /// what to ask of Ghostty, or nil when the selection stays where it is
    /// (no matches, or the only one already selected). Past the oldest match
    /// an older step wraps to the newest, past the newest a newer step to the
    /// oldest.
    mutating func step(_ step: SearchStep) -> SearchMove? {
        guard counted else {
            // Uncounted: Ghostty knows its matches and its ends, the grid
            // does not; pass the step on (Ghostty stops at the ends).
            return .navigate(step == .newer ? .previous : .next)
        }
        guard total > 0 else {
            index = -1
            return nil
        }
        switch step {
        case .start, .older:
            if index < 0 {
                index = 0
                return .navigate(.next)
            }
            guard index + 1 < total else {
                guard total > 1 else { return nil }
                index = 0
                return .wrap(.next)
            }
            index += 1
            return .navigate(.next)
        case .newer:
            if index < 0 {
                index = total - 1
                return .navigate(.previous)
            }
            guard index > 0 else {
                guard total > 1 else { return nil }
                index = total - 1
                return .wrap(.previous)
            }
            index -= 1
            return .navigate(.previous)
        }
    }

    /// The terminal's text changed and now holds `newTotal` matches. New
    /// output lands at the newest end, so the selected match moves older by
    /// the number of matches added; matches that left (scrollback trimmed at
    /// the oldest end, a clear) only clamp it.
    mutating func recount(_ newTotal: Int) {
        guard counted else { return }
        let count = max(0, newTotal)
        defer { total = count }
        guard count > 0 else {
            index = -1
            return
        }
        guard index >= 0 else { return }
        if count > total { index += count - total }
        index = min(index, count - 1)
    }

    /// The terminal was seeded again (contract 8) and now holds `newTotal`
    /// matches. A seed replaces what lies above the viewport, never below
    /// it (live output is held while it lands): the matches the terminal had
    /// keep their order from the newest, and a deeper seed only adds older
    /// ones. So the selected match keeps its index.
    mutating func reseeded(_ newTotal: Int) {
        guard counted else { return }
        total = max(0, newTotal)
        index = total == 0 ? -1 : min(index, total - 1)
    }

    /// Ghostty ran a first selection and the steps queued behind it over
    /// `newTotal` matches: with nothing selected `next` takes the newest and
    /// `previous` the oldest; each further step moves one older or newer and
    /// stops at the ends.
    mutating func landed(total newTotal: Int, navigations: [SearchNavigation]) {
        guard counted else { return }
        total = max(0, newTotal)
        guard total > 0, let first = navigations.first else {
            index = -1
            return
        }
        var position = first == .next ? 0 : total - 1
        for step in navigations.dropFirst() {
            position = step == .next ? min(position + 1, total - 1) : max(position - 1, 0)
        }
        index = position
    }

    /// Nothing selected any more (the matches stay highlighted).
    mutating func deselect() {
        index = -1
    }

    /// How to select the same match again after Ghostty's search restarted
    /// with nothing selected: from the nearer end — `next` from the newest,
    /// `previous` from the oldest, one action per step. Nil when nothing is
    /// selected, the count is unknown, or it is more than `maxSteps` away.
    func reselection(maxSteps: Int) -> (navigation: SearchNavigation, steps: Int)? {
        guard counted, index >= 0, index < total else { return nil }
        let fromNewest = index + 1
        let fromOldest = total - index
        guard min(fromNewest, fromOldest) <= maxSteps else { return nil }
        return fromNewest <= fromOldest ? (.next, fromNewest) : (.previous, fromOldest)
    }
}

/// Ghostty's `navigate_search` argument.
enum SearchNavigation: String, Equatable {
    case next, previous

    var action: String { "navigate_search:\(rawValue)" }
}

/// What one search step asks of Ghostty.
enum SearchMove: Equatable {
    /// One `navigate_search` from the current selection.
    case navigate(SearchNavigation)
    /// Past an end, where Ghostty's search stops: start it again (nothing
    /// selected) and navigate once it has its matches — `next` selects the
    /// newest, `previous` the oldest.
    case wrap(SearchNavigation)

    var navigation: SearchNavigation {
        switch self {
        case let .navigate(navigation), let .wrap(navigation): navigation
        }
    }
}

/// Counts matches the way Ghostty's search finds them: an ASCII
/// case-insensitive substring search (`std.ascii.indexOfIgnoreCase` in its
/// `SlidingWindow.next`) over the terminal's text, soft-wrapped rows joined,
/// matches not overlapping.
enum SearchMatcher {
    static func count(of needle: String, in text: [UInt8]) -> Int {
        let pattern = Array(needle.utf8).map(fold)
        guard !pattern.isEmpty, text.count >= pattern.count else { return 0 }
        let first = pattern[0]
        let last = text.count - pattern.count
        var count = 0
        var start = 0
        while start <= last {
            guard fold(text[start]) == first else {
                start += 1
                continue
            }
            var offset = 1
            while offset < pattern.count, fold(text[start + offset]) == pattern[offset] {
                offset += 1
            }
            if offset == pattern.count {
                count += 1
                start += pattern.count
            } else {
                start += 1
            }
        }
        return count
    }

    static func count(of needle: String, in text: String) -> Int {
        count(of: needle, in: Array(text.utf8))
    }

    /// ASCII lower case; every other byte as it is.
    @inline(__always)
    private static func fold(_ byte: UInt8) -> UInt8 {
        byte >= 0x41 && byte <= 0x5A ? byte | 0x20 : byte
    }
}

// MARK: - Actions

/// `raum_grid_perform`'s actions and the Ghostty binding each runs. `paste`
/// is special: a harness pane with an image-only clipboard gets Ctrl+V.
enum TerminalAction: String, CaseIterable {
    case copy
    case paste
    case selectAll = "select-all"
    case clear
    case scrollToBottom = "scroll-to-bottom"
    case scrollToTop = "scroll-to-top"

    var bindingAction: String {
        switch self {
        case .copy: "copy_to_clipboard"
        case .paste: "paste_from_clipboard"
        case .selectAll: "select_all"
        // Screen and scrollback, as the web's `term.clear()` and Ghostty's
        // Cmd+K.
        case .clear: "clear_screen"
        case .scrollToBottom: "scroll_to_bottom"
        case .scrollToTop: "scroll_to_top"
        }
    }
}

// MARK: - Scroll state

/// Whether a terminal's viewport has left the bottom (`scroll-state`),
/// reported only when that changes.
struct ScrollState: Equatable {
    private(set) var scrolledUp = false

    /// Ghostty's scrollbar (rows): `offset` rows above the viewport, `length`
    /// rows shown, `total` rows of scrollback and screen. Returns the new
    /// state when it changed.
    mutating func update(total: UInt64, offset: UInt64, length: UInt64) -> Bool? {
        let up = offset &+ length < total
        guard up != scrolledUp else { return nil }
        scrolledUp = up
        return up
    }

    /// The terminal is gone (or new): back at the bottom. Returns false when
    /// that is a change to report.
    mutating func reset() -> Bool? {
        guard scrolledUp else { return nil }
        scrolledUp = false
        return false
    }
}

// MARK: - Keyboard hand-off

/// `raum_grid_perform`'s `blur` / `focus` (contract 7): web UI over a native
/// terminal (the find bar, the body menu) takes the keyboard and gives it
/// back. The hand-off belongs to the terminal that gave the keyboard up:
/// while the snapshot's focus stays on it, no snapshot pulls the keyboard
/// back, and a key that still finds a grid terminal first responder is
/// handed to the webview. It ends with `focus`, a press in a pane, the focus
/// moving to any other terminal (another pane, or another tab of the same
/// pane — a new tab, a closed one), or that terminal going away.
struct KeyboardHandoff: Equatable {
    /// The terminal that gave the keyboard to the web.
    struct Holder: Equatable {
        var pane: String?
        var session: String
    }

    private(set) var holder: Holder?
    var blurred: Bool { holder != nil }

    /// `blur`: the terminal of `session` (in `pane`) gave the keyboard to the
    /// web. Only when a grid terminal actually had it.
    mutating func blur(pane: String?, session: String) {
        holder = Holder(pane: pane, session: session)
    }

    /// `focus`: whether the session's terminal takes the keyboard back —
    /// only if its pane is still the focused one, it is shown, and the
    /// window is key. Otherwise nothing changes.
    mutating func focus(paneIsFocused: Bool, displayed: Bool, windowIsKey: Bool) -> Bool {
        guard paneIsFocused, displayed, windowIsKey else { return false }
        holder = nil
        return true
    }

    /// The user pressed in a pane: the keyboard follows the pointer again.
    mutating func pointerDown() {
        holder = nil
    }

    /// The snapshot's focus moved to `session` in `pane` (nil: no terminal).
    /// Whether the grid may give that terminal the keyboard: not while it is
    /// still the one that gave it to the web; any other ends the hand-off.
    mutating func focusChanged(pane: String?, session: String?) -> Bool {
        guard let holder else { return true }
        if holder.session == session, holder.pane == pane { return false }
        self.holder = nil
        return true
    }

    /// A terminal went away (tab closed, pane parked): a hand-off it started
    /// ends, so the next terminal to get the focus takes the keyboard.
    mutating func terminalGone(_ session: String) {
        if holder?.session == session { holder = nil }
    }

    /// Whether a key goes to the grid terminal that is first responder, or
    /// is handed to the webview (blurred).
    func keyGoesToTerminal(responderIsGridTerminal: Bool) -> Bool {
        responderIsGridTerminal && !blurred
    }
}

// MARK: - Copy on select

enum CopyOnSelect {
    /// A selection is copied on release unless it is blank.
    static func shouldCopy(_ text: String?) -> Bool {
        guard let text else { return false }
        return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
}

// MARK: - Links

/// The link under the pointer for the body context menu, read from the row
/// under it when Ghostty reports no hovered link (Ghostty highlights a plain
/// URL only while Command is held).
enum TerminalLinks {
    /// The URL pattern of xterm's `WebLinksAddon`, which raum's links
    /// followed before the grid was native.
    private static let pattern = try? NSRegularExpression(
        pattern: #"(?i:https?)://[^\s"'!*(){}|\\\^<>`]*[^\s"':,.!?{}|\\\^~\[\]`()<>]"#
    )

    /// The URL in `line` (one terminal row) that covers cell `column`.
    static func link(in line: String, column: Int) -> String? {
        guard let pattern, column >= 0 else { return nil }
        let text = line as NSString
        // The UTF-16 offset of the character at the cell: wide characters
        // take two cells.
        guard let offset = utf16Offset(ofColumn: column, in: line) else { return nil }
        for match in pattern.matches(in: line, range: NSRange(location: 0, length: text.length)) {
            let range = match.range
            if offset >= range.location, offset < range.location + range.length {
                return text.substring(with: range)
            }
        }
        return nil
    }

    /// The UTF-16 offset of the character covering `column`, or nil past the
    /// end of the line.
    static func utf16Offset(ofColumn column: Int, in line: String) -> Int? {
        var cell = 0
        var offset = 0
        for character in line {
            let width = cellWidth(character)
            if column < cell + max(width, 1) { return offset }
            cell += width
            offset += character.utf16.count
        }
        return nil
    }

    /// Cells a character takes: two for East Asian wide and emoji
    /// presentation, one otherwise.
    static func cellWidth(_ character: Character) -> Int {
        guard let scalar = character.unicodeScalars.first else { return 1 }
        if character.unicodeScalars.count > 1, character.unicodeScalars.contains(where: { $0.value == 0xFE0F }) {
            return 2
        }
        if scalar.properties.isEmojiPresentation { return 2 }
        switch scalar.value {
        case 0x1100 ... 0x115F, 0x2E80 ... 0x303E, 0x3041 ... 0x33FF, 0x3400 ... 0x4DBF,
             0x4E00 ... 0x9FFF, 0xA000 ... 0xA4CF, 0xAC00 ... 0xD7A3, 0xF900 ... 0xFAFF,
             0xFE30 ... 0xFE4F, 0xFF00 ... 0xFF60, 0xFFE0 ... 0xFFE6, 0x20000 ... 0x3FFFD:
            return 2
        default:
            return 1
        }
    }
}
