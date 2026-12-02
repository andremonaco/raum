import Foundation

// Contract 8 of `native/PLAN.md`: history on demand. A native terminal holds
// the newest rows tmux gave it (the seed); when the user scrolls to the top of
// them the grid asks for more (`history-request`), and the backend seeds the
// terminal again with a deeper window between `raum_grid_seed_begin` and
// `raum_grid_seed_end`, during which the view must stay on the same content.
//
// The pure parts live here, apart from AppKit and Ghostty, so they can be
// tested on their own: when to ask (`HistoryTrigger`), how the bytes of a
// seed and the live output after it are routed (`SeedGate`), and how the
// viewport is put back (`SeedRestore`). `GridTerminals.swift` and
// `GridView+Terminal.swift` apply them.
//
// What Ghostty 1.3.1 does here (checked against real surfaces in the tests):
// a seed starts with RIS, which clears the scrollback, the selection and the
// search, and puts the viewport at the bottom; while synchronized output
// (DEC 2026, which every seed turns on right after its RIS) is on, the
// renderer builds no new frame and reports no scrollbar change, for at most
// about a second; the scroll binding actions (`scroll_to_bottom`,
// `scroll_page_lines`, `scroll_to_row`) are queued to the IO thread and land
// a moment after the call returns, while a wheel scroll and a search step
// move the viewport at once.

// MARK: - Viewport

/// Where a terminal's viewport is, in rows, as Ghostty's scrollbar reports
/// it.
struct TerminalViewport: Equatable {
    /// Rows of content: scrollback and screen.
    var total: UInt64
    /// Rows above the viewport.
    var offset: UInt64
    /// Rows the viewport shows.
    var length: UInt64

    /// Rows below the viewport: how far it is from the bottom of the
    /// content. A seed keeps this, because it changes what lies above the
    /// viewport, not below it (live output is held while it lands).
    var rowsBelow: UInt64 {
        let end = offset &+ length
        return total > end ? total - end : 0
    }

    var atBottom: Bool { rowsBelow == 0 }

    /// Whether there is anything to scroll back to (never on the alternate
    /// screen, which has no scrollback).
    var hasScrollback: Bool { total > length }
}

// MARK: - When to ask for more

/// When a terminal sends `history-request`.
///
/// A request goes out when a scroll of the user's moves the viewport up to
/// within one screen of the top of the scrollback (`prefetchRows`), so the
/// deeper history usually lands before the user reaches the edge. Only the
/// user's scrolling counts: the wheel or trackpad (momentum included), a
/// key, or the `scroll-to-top` action, within `userScrollWindow` before the
/// viewport moved — never a seed, a search step, output or a resize. A
/// viewport on the alternate screen or without scrollback never asks.
///
/// Once per arrival: after a request the trigger is disarmed until the
/// viewport goes back to the bottom or more than two screens below the top,
/// or a seed lands that made the content taller; and while a request is in
/// flight (`requestCooldown`, cut short by any seed landing) it does not
/// repeat even if re-armed.
struct HistoryTrigger {
    /// How long after the user's last scroll input a viewport move is still
    /// read as theirs (Ghostty reports the scrollbar a frame or two after the
    /// scroll; momentum keeps sending input while it coasts).
    static let userScrollWindow: TimeInterval = 0.6
    /// After a request, no other for this long unless a seed lands first
    /// (the backend may have nothing older to send).
    static let requestCooldown: TimeInterval = 3
    /// The first scrollbar report within this long after a seed landed is
    /// the seed's own: it re-arms (if the content grew) but never asks.
    static let seedSettleWindow: TimeInterval = 0.5

    /// The band at the top, in rows above the viewport, where a request is
    /// sent: one screen.
    static func prefetchRows(length: UInt64) -> UInt64 { max(length, 1) }

    private(set) var armed = true
    private(set) var seeding = false
    private(set) var last: TerminalViewport?
    private var cooldownUntil: TimeInterval?
    private var landed: (at: TimeInterval, total: UInt64)?

    /// A scrollbar report. `userScrolled`: the user's scroll input came
    /// within `userScrollWindow`. True when a request should go out now.
    mutating func update(_ viewport: TerminalViewport, userScrolled: Bool, now: TimeInterval) -> Bool {
        let previous = last
        last = viewport
        let band = Self.prefetchRows(length: viewport.length)
        if viewport.atBottom || viewport.offset > band.multipliedReportingOverflow(by: 2).partialValue {
            armed = true
        }
        if seeding { return false }
        if let seed = landed {
            landed = nil
            if now - seed.at <= Self.seedSettleWindow {
                if viewport.total > seed.total { armed = true }
                return false
            }
        }
        guard userScrolled, armed, viewport.hasScrollback, !viewport.atBottom, viewport.offset <= band,
              let previous, viewport.offset < previous.offset
        else { return false }
        if let until = cooldownUntil, now < until { return false }
        armed = false
        cooldownUntil = now + Self.requestCooldown
        return true
    }

    /// A seed started replacing the content: nothing it does asks.
    mutating func seedStarted() {
        seeding = true
    }

    /// A seed landed (or was given up). The next scrollbar report is its
    /// own: compared with the content before it, a taller one re-arms.
    mutating func seedLanded(now: TimeInterval) {
        seeding = false
        cooldownUntil = nil
        landed = (now, last?.total ?? 0)
    }
}

// MARK: - The bytes of a seed

/// One session's output around a seed (`raum_grid_seed_begin` …
/// `raum_grid_seed_end`).
///
/// Every seed ends with `syncEnd` (synchronized output off; it turned it on
/// right after its reset), so Ghostty shows the old frame until the new
/// content is complete. The gate keeps that last `syncEnd` back while the
/// window is open, so synchronized output stays on until the grid has put
/// the viewport back (`settle`): the user never sees the new content at the
/// wrong place, nor the reset. Live output that arrives after the seed is
/// held until then too, so the distance from the bottom the grid restores is
/// measured on the seed's content alone, and then delivered in order.
///
/// Phases: `open` (bytes pass), `seeding` (the seed's bytes pass, minus the
/// last `syncEnd.count` bytes, which wait so a closing `syncEnd` split across
/// two feeds is still recognized), `settling` (the seed is complete; live
/// output waits for `settle`).
struct SeedGate {
    /// `ESC [ ? 2 0 2 6 l`: the last bytes of every seed.
    static let syncEnd = Data("\u{1b}[?2026l".utf8)
    /// Live output held while settling, at most; past it everything goes
    /// out at once (the restore may then miss by those rows).
    static let maxHeldBytes = 8 << 20

    enum Phase: Equatable {
        case open, seeding, settling
    }

    private(set) var phase: Phase = .open
    /// The window in progress (given by `begin`): a restore or a watchdog
    /// of another one is stale.
    private(set) var generation: UInt64 = 0
    /// The newest seed bytes not passed on yet (at most `syncEnd.count`).
    private var tail = Data()
    /// The seed's closing `syncEnd` was kept back.
    private(set) var endHeld = false
    private var held: [Data] = []
    private var heldBytes = 0

    /// `raum_grid_seed_begin`. `next` names the window if this starts one (a
    /// number never used before for this session). Returns the bytes to
    /// deliver now and whether this opened a new window (false: a seed
    /// already in progress, or one not yet settled, continues — the viewport
    /// to keep is still the one from before the first).
    mutating func begin(next: UInt64) -> (deliver: [Data], fresh: Bool) {
        switch phase {
        case .open:
            phase = .seeding
            generation = next
            tail = Data()
            endHeld = false
            return ([], true)
        case .seeding:
            return ([], false)
        case .settling:
            // A newer seed before the last one settled: the held live
            // output goes ahead of it; the kept-back `syncEnd` stays back,
            // so the old frame stays up through both.
            let out = held
            held = []
            heldBytes = 0
            phase = .seeding
            generation = next
            return (out, false)
        }
    }

    /// Bytes for the session (`raum_grid_feed`). Returns what to deliver now.
    mutating func feed(_ data: Data) -> [Data] {
        switch phase {
        case .open:
            return [data]
        case .seeding:
            let keep = Self.syncEnd.count
            if tail.count + data.count <= keep {
                tail.append(data)
                return []
            }
            if data.count >= keep {
                var out: [Data] = []
                if !tail.isEmpty { out.append(tail) }
                // A slice, not a copy: the seed can be tens of MB and this
                // runs under the registry's lock.
                if data.count > keep { out.append(data.prefix(data.count - keep)) }
                tail = Data(data.suffix(keep))
                return out
            }
            var joined = tail
            joined.append(data)
            let out = Data(joined.prefix(joined.count - keep))
            tail = Data(joined.suffix(keep))
            return [out]
        case .settling:
            held.append(data)
            heldBytes += data.count
            guard heldBytes > Self.maxHeldBytes else { return [] }
            let out = [Self.syncEnd] + held
            reset()
            return out
        }
    }

    /// `raum_grid_seed_end`: the seed is complete. Returns the bytes to
    /// deliver now (its closing `syncEnd` kept back) and the window's
    /// generation, or nil when no seed was in progress.
    mutating func end() -> (deliver: [Data], generation: UInt64)? {
        guard phase == .seeding else { return nil }
        var last = tail
        tail = Data()
        if last.count >= Self.syncEnd.count, last.suffix(Self.syncEnd.count) == Self.syncEnd {
            last = Data(last.prefix(last.count - Self.syncEnd.count))
            endHeld = true
        }
        phase = .settling
        return (last.isEmpty ? [] : [last], generation)
    }

    /// The grid put the viewport back: synchronized output off (also when
    /// the seed's own was not kept back: harmless), then the held live
    /// output. Nil when `generation` is not the window settling now.
    mutating func settle(_ generation: UInt64) -> [Data]? {
        guard phase == .settling, generation == self.generation else { return nil }
        let out = [Self.syncEnd] + held
        reset()
        return out
    }

    /// Give up (a watchdog): everything kept back goes out, in order, and
    /// the gate is open again (a late restore of this window finds it so).
    mutating func abandon() -> [Data] {
        guard phase != .open else { return [] }
        var out: [Data] = []
        if !tail.isEmpty { out.append(tail) }
        out.append(Self.syncEnd)
        out += held
        reset()
        return out
    }

    private mutating func reset() {
        phase = .open
        tail = Data()
        endHeld = false
        held = []
        heldBytes = 0
    }
}

/// What the user saw when a seed began, read on the backend's thread just
/// before the seed's bytes: the viewport's rows as text (so the grid can tell
/// when the restored viewport shows them again) and where the viewport was
/// (used only when the terminal has no fresher scrollbar report by the time
/// of the restore).
struct SeedRecord: Equatable {
    var viewport: TerminalViewport?
    var text: String?
    /// The history rows the seed carries (`raum_grid_seed_begin`; 0
    /// unknown): the last of a continued window's seeds.
    var rows: Int64 = 0

    var rowsBelow: UInt64 { viewport?.rowsBelow ?? 0 }
}

// MARK: - How much a terminal may hold

/// The scrollback limits a terminal's surface can have (contract 8).
///
/// Ghostty fixes a surface's `scrollback-limit` when it creates it (a later
/// configuration does not change it, checked), so a terminal that needs more
/// room gets a new surface, built on a Ghostty app whose configuration has
/// the larger limit, inside the invisible swap of the seed that needs it. A
/// terminal starts at the base and goes back to it with any seed of base
/// depth (the backend sends one after `history-release`, or when it creates
/// the terminal again).
///
/// The limit is bytes of page memory. Measured on Ghostty 1.3.1, a row costs
/// ~12.66 bytes per column (1,476 B at 117 columns, 2,970 at 235, 3,856 at
/// 305), so `capacity` uses 12.7 per column plus 16 and keeps 1 MiB aside,
/// which under-counts slightly (a 64 MiB surface held 45,002 rows at 117
/// columns; this says 43,981).
enum ScrollbackTiers {
    static let mib = 1024 * 1024
    /// Every terminal's surface until a seed needs more: 32 MiB (~22,000
    /// rows at 117 columns, ~10,600 at 250).
    static let base = 32 * mib
    /// The larger surfaces, smallest first; the last holds tmux's 100,000
    /// rows up to ~250 columns.
    static let tiers = [32 * mib, 64 * mib, 128 * mib, 192 * mib, 256 * mib, 320 * mib]
    static var deepest: Int { tiers[tiers.count - 1] }
    /// Rows a seed carries without deepening (the backend's first seed).
    static let baseDepth = 10000
    /// Rows a seed carries without the user having dug: the base depth plus
    /// up to 10,000 of a continued session's earlier history (a shell
    /// respawned after a reboot). Such a seed gets no headroom, so a
    /// continued shell goes back to the base like any other terminal.
    static let ordinaryDepth = 20000
    /// Room for live output above a deep seed, so the rows just loaded are
    /// not evicted at once.
    static let headroomRows = 10000
    static let overheadBytes = mib

    static func bytesPerRow(columns: Int) -> Int {
        Int((12.7 * Double(max(columns, 1))).rounded(.up)) + 16
    }

    /// Rows (scrollback and screen) a surface with `limit` holds at
    /// `columns`.
    static func capacity(limit: Int, columns: Int) -> Int {
        max(0, limit - overheadBytes) / bytesPerRow(columns: columns)
    }

    /// The limit for a seed carrying `rows` history rows into a terminal of
    /// `columns` × `screenRows`. Nil: unknown depth, keep the surface. Up to
    /// the ordinary depth, the smallest tier that holds the rows and the
    /// screen: the base, except where 32 MiB holds fewer (wide panes, or a
    /// continued shell at ~140+ columns), where the seed would be evicted at
    /// once and its oldest rows never reachable. Deeper (the user dug), the
    /// smallest tier that holds the rows, the screen and the headroom. At
    /// most the deepest.
    static func limit(forRows rows: Int, columns: Int, screenRows: Int) -> Int? {
        guard rows > 0 else { return nil }
        let needed = rows + screenRows + (rows > ordinaryDepth ? headroomRows : 0)
        return tiers.first { capacity(limit: $0, columns: columns) >= needed } ?? deepest
    }

    /// Whether a terminal whose last seed carried `rows` would shrink if
    /// seeded again at base depth: only after the user dug (a continued
    /// shell's ordinary seed is no smaller the next time), so only then does
    /// it say `history-release`.
    static func releasable(lastSeedRows rows: Int64) -> Bool {
        rows > Int64(ordinaryDepth)
    }

    /// The most history rows a seed into a terminal of this size can carry:
    /// what the deepest surface holds, less the screen and the headroom.
    static func maxSeedRows(columns: Int, screenRows: Int) -> Int {
        max(baseDepth, capacity(limit: deepest, columns: columns) - screenRows - headroomRows)
    }
}

// MARK: - Putting the viewport back

enum SeedRestore {
    /// `scroll_page_lines` takes a 16-bit count.
    static let maxLinesPerAction: UInt64 = 30000
    /// How often, and how many times, the grid looks whether the restore has
    /// landed before it lets the new frame show anyway.
    static let pollInterval: TimeInterval = 0.002
    static let maxPolls = 60

    /// The binding actions that put the viewport `rowsBelow` rows above the
    /// bottom of the content: to the bottom, then up. Relative to the
    /// bottom because that is what a seed leaves alone; Ghostty reports no
    /// total while synchronized output is on, so a row from the top could
    /// not be computed.
    static func actions(rowsBelow: UInt64) -> [String] {
        var actions = ["scroll_to_bottom"]
        var left = rowsBelow
        while left > 0 {
            let step = min(left, maxLinesPerAction)
            actions.append("scroll_page_lines:-\(step)")
            left -= step
        }
        return actions
    }

    /// Whether the viewport shows what it should, so synchronized output may
    /// end: the rows the user saw (`expected`) are back, or the queued
    /// scroll has at least moved the viewport off where the seed left it
    /// (`before`; reflow may make the rows differ slightly). Unreadable text
    /// waits for nothing.
    static func landed(current: String?, expected: String?, before: String?) -> Bool {
        guard let current else { return true }
        if let expected, current == expected { return true }
        guard let before else { return true }
        return current != before
    }
}
