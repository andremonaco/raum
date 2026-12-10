import AppKit
import GhosttyKit
import GhosttyTerminal

/// Terminal sessions of the grid by tmux session id, reachable from any
/// thread so `raum_grid_feed` never waits on the main thread.
///
/// A session is created on first use, by whichever comes first: output for
/// it (`raum_grid_feed`) or a snapshot naming it. Output that arrives before
/// the snapshot is buffered by the session itself (Ghostty keeps up to 1 MiB
/// until a surface attaches), so a reattach replay is not lost to the race.
/// Sessions no snapshot has named yet are capped, oldest dropped first.
///
/// A session the grid tore down (its tab stopped being a native body, e.g.
/// parked) is *released*: late output for it is dropped instead of starting
/// a new buffer nobody would read, until a snapshot names it as a native
/// body again (`expect`, called as soon as the snapshot is decoded).
final class GridSessionRegistry: @unchecked Sendable {
    private let lock = NSLock()
    private var sessions: [String: InMemoryTerminalSession] = [:]
    /// Created by output alone, in creation order.
    private var unclaimed: [String] = []
    private let maxUnclaimed = 32
    /// Torn down by the grid, oldest first (bounded; ids only).
    private var released: [String] = []
    private var releasedSet: Set<String> = []
    private let maxReleased = 512
    /// Builds a session for an id; set when the grid is created.
    private var factory: (@Sendable (String) -> InMemoryTerminalSession)?
    /// Sessions whose output a search is watching, and those of them that
    /// received output since the search last looked.
    private var watched: Set<String> = []
    private var marked: Set<String> = []
    /// Seeds in progress and what the user saw when each began (contract 8).
    private var gates: [String: SeedGate] = [:]
    private var records: [String: SeedRecord] = [:]
    /// Each terminal's latest scrollbar, for a seed that begins off the main
    /// thread.
    private var viewports: [String: TerminalViewport] = [:]
    /// Names seed windows, never reused.
    private var seedCounter: UInt64 = 0
    /// Seeds waiting for a new surface: what arrived for the session since,
    /// in order, and what the user saw when the first began.
    private var preparing: [String: [SeedOp]] = [:]
    private var preparedRecords: [String: SeedRecord] = [:]
    /// Each terminal's size as last reported to the backend, and those whose
    /// reports wait (a surface swap) with the latest one held back.
    private var sizes: [String: GridSize] = [:]
    private var muted: Set<String> = []
    private var heldSizes: [String: GridSize] = [:]
    /// New terminals whose surface has not reported its real size yet.
    private var firstSizes: [String: FirstSize] = [:]
    struct FirstSize {
        /// The surface's real size, once known.
        var expected: GridSize?
        /// The latest report held back.
        var held: GridSize?
    }
    /// Each terminal surface's scrollback limit.
    private var limits: [String: Int] = [:]

    enum SeedOp {
        case begin(rows: Int64)
        case feed(Data)
        case end
    }

    func setFactory(_ factory: (@Sendable (String) -> InMemoryTerminalSession)?) {
        lock.lock()
        defer { lock.unlock() }
        self.factory = factory
    }

    /// Output for a session (`raum_grid_feed`): to its terminal, through the
    /// seed in progress if there is one. Delivered under the lock, so output
    /// fed from several threads keeps the order the gate decides.
    func feed(_ id: String, _ data: Data) {
        lock.lock()
        defer { lock.unlock() }
        if preparing[id] != nil {
            preparing[id]?.append(.feed(data))
            return
        }
        feedLocked(id, data)
    }

    /// Caller holds the lock.
    private func feedLocked(_ id: String, _ data: Data) {
        guard let session = sessionLocked(id) else { return }
        guard var gate = gates[id] else {
            session.receive(data)
            return
        }
        let out = gate.feed(data)
        store(gate, for: id)
        for chunk in out { session.receive(chunk) }
    }

    /// The session for output. Creates an unclaimed one when needed.
    func sessionForOutput(_ id: String) -> InMemoryTerminalSession? {
        lock.lock()
        defer { lock.unlock() }
        return sessionLocked(id)
    }

    /// Caller holds the lock.
    private func sessionLocked(_ id: String) -> InMemoryTerminalSession? {
        if let session = sessions[id] {
            if watched.contains(id) { marked.insert(id) }
            return session
        }
        guard let factory, !releasedSet.contains(id) else { return nil }
        let session = factory(id)
        sessions[id] = session
        unclaimed.append(id)
        if unclaimed.count > maxUnclaimed {
            let dropped = unclaimed.removeFirst()
            sessions[dropped] = nil
        }
        return session
    }

    /// The session for a terminal view a snapshot asks for.
    func claim(_ id: String) -> InMemoryTerminalSession? {
        lock.lock()
        defer { lock.unlock() }
        unclaimed.removeAll { $0 == id }
        unrelease(id)
        if let session = sessions[id] { return session }
        guard let factory else { return nil }
        let session = factory(id)
        sessions[id] = session
        return session
    }

    func remove(_ id: String) {
        lock.lock()
        defer { lock.unlock() }
        sessions[id] = nil
        unclaimed.removeAll { $0 == id }
        forgetSeedLocked(id)
    }

    /// Drop the session and its buffered output, and ignore output for it
    /// until a snapshot names it again.
    func release(_ id: String) {
        lock.lock()
        defer { lock.unlock() }
        sessions[id] = nil
        unclaimed.removeAll { $0 == id }
        forgetSeedLocked(id)
        guard !releasedSet.contains(id) else { return }
        released.append(id)
        releasedSet.insert(id)
        if released.count > maxReleased {
            releasedSet.remove(released.removeFirst())
        }
    }

    /// A snapshot names these sessions as native bodies: accept their output
    /// again (buffered until the grid shows them). Any thread.
    func expect(_ ids: Set<String>) {
        guard !ids.isEmpty else { return }
        lock.lock()
        defer { lock.unlock() }
        for id in ids { unrelease(id) }
    }

    /// Caller holds the lock.
    private func unrelease(_ id: String) {
        guard releasedSet.remove(id) != nil else { return }
        released.removeAll { $0 == id }
    }

    func removeAll() {
        lock.lock()
        defer { lock.unlock() }
        sessions.removeAll()
        unclaimed.removeAll()
        released.removeAll()
        releasedSet.removeAll()
        watched.removeAll()
        marked.removeAll()
        gates.removeAll()
        records.removeAll()
        viewports.removeAll()
        preparing.removeAll()
        preparedRecords.removeAll()
        sizes.removeAll()
        muted.removeAll()
        heldSizes.removeAll()
        firstSizes.removeAll()
        limits.removeAll()
    }

    // MARK: Seeds (contract 8)

    /// A session's terminal reported where its viewport is (main thread).
    func noteViewport(_ id: String, _ viewport: TerminalViewport?) {
        lock.lock()
        defer { lock.unlock() }
        viewports[id] = viewport
    }

    /// What `beginSeed` decided.
    enum SeedStart: Equatable {
        /// Not for a terminal of the grid (released, or no grid).
        case ignored
        /// A window opened or continued; the main thread hears `generation`
        /// (nil: a continuation queued behind a surface being prepared).
        case opened(generation: UInt64?)
        /// The seed needs a surface with another scrollback limit: its bytes
        /// wait until the grid has built it (`replayPrepared`).
        case rebuild(limit: Int)
    }

    /// `raum_grid_seed_begin`: a seed carrying `rows` history rows follows (0:
    /// unknown). Records what the user sees (unless this continues a seed
    /// that has not settled yet, whose record stands: the old frame is still
    /// what is on screen). A seed that needs a surface with another
    /// scrollback limit (`ScrollbackTiers`) is queued, with everything after
    /// it, until the grid has built one; resize reports wait meanwhile.
    func beginSeed(_ id: String, rows: Int64 = 0) -> SeedStart {
        lock.lock()
        guard factory != nil, !releasedSet.contains(id) else {
            lock.unlock()
            return .ignored
        }
        if preparing[id] != nil {
            preparing[id]?.append(.begin(rows: rows))
            lock.unlock()
            return .opened(generation: nil)
        }
        // A seed that needs another limit gets a new surface — also when
        // the last seed is still settling: that window continues (its held
        // output goes ahead, the old frame stays up, its record stands) and
        // this seed waits for the surface like any other.
        let phase = gates[id]?.phase ?? .open
        if phase != .seeding, let current = limits[id], let size = sizes[id],
           let target = ScrollbackTiers.limit(
               forRows: Int(clamping: rows), columns: size.columns, screenRows: size.rows
           ),
           target != current
        {
            preparing[id] = [.begin(rows: rows)]
            muted.insert(id)
            guard phase == .open else {
                _ = openLocked(id)
                records[id]?.rows = rows
                lock.unlock()
                return .rebuild(limit: target)
            }
            let session = sessions[id]
            let viewport = viewports[id]
            lock.unlock()
            let record = SeedRecord(viewport: viewport, text: session?.readViewportText(), rows: rows)
            lock.lock()
            if preparing[id] != nil { preparedRecords[id] = record }
            lock.unlock()
            return .rebuild(limit: target)
        }
        let opened = openLocked(id)
        let session = sessions[id]
        let viewport = viewports[id]
        if !opened.fresh { records[id]?.rows = rows }
        lock.unlock()
        guard opened.fresh else { return .opened(generation: opened.generation) }
        // Read outside the lock (it waits for Ghostty's terminal lock). The
        // seed's bytes come after this returns, and the backend holds live
        // output meanwhile, so the text is what the viewport shows.
        let record = SeedRecord(viewport: viewport, text: session?.readViewportText(), rows: rows)
        lock.lock()
        if gates[id]?.generation == opened.generation { records[id] = record }
        lock.unlock()
        return .opened(generation: opened.generation)
    }

    /// Caller holds the lock: open (or continue) the session's window.
    private func openLocked(_ id: String) -> (generation: UInt64, fresh: Bool) {
        var gate = gates[id] ?? SeedGate()
        seedCounter &+= 1
        let (out, fresh) = gate.begin(next: seedCounter)
        gates[id] = gate
        if let session = sessions[id] { for chunk in out { session.receive(chunk) } }
        return (gate.generation, fresh)
    }

    /// What replaying a prepared seed set off, for the caller to pass on.
    enum SeedEvent {
        case began(generation: UInt64)
        case ended(generation: UInt64, session: InMemoryTerminalSession?, record: SeedRecord?)
    }

    /// The grid built the surface a queued seed waits for (or gave up on
    /// it): replay what was queued, in order, as if it arrived now. Main
    /// thread.
    func replayPrepared(_ id: String) -> [SeedEvent] {
        lock.lock()
        defer { lock.unlock() }
        guard let ops = preparing.removeValue(forKey: id) else { return [] }
        let record = preparedRecords.removeValue(forKey: id)
        var events: [SeedEvent] = []
        for op in ops {
            switch op {
            case let .begin(rows):
                let opened = openLocked(id)
                if opened.fresh {
                    records[id] = record
                } else {
                    records[id]?.rows = rows
                }
                events.append(.began(generation: opened.generation))
            case let .feed(data):
                feedLocked(id, data)
            case .end:
                if let ended = endLocked(id) {
                    events.append(.ended(generation: ended.generation, session: ended.session, record: ended.record))
                }
            }
        }
        return events
    }

    /// Whether a seed of `id` waits for its new surface (inspection, and the
    /// watchdog).
    func isPreparing(_ id: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return preparing[id] != nil
    }

    // MARK: Sizes and limits (contract 8)

    /// A resize report from a session's surface (any thread): false while
    /// its terminal swaps surfaces — a new surface reports Ghostty's default
    /// size first, which must not reach tmux — and the size is kept for
    /// `unmuteResize`.
    func reportResize(_ id: String, columns: Int, rows: Int) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        let size = GridSize(columns: columns, rows: rows)
        if muted.contains(id) {
            heldSizes[id] = size
            return false
        }
        if var first = firstSizes[id] {
            guard first.expected == size else {
                first.held = size
                firstSizes[id] = first
                return false
            }
            firstSizes[id] = nil
        }
        sizes[id] = size
        return true
    }

    /// A new terminal is about to get its surface: hold its size reports
    /// until one is the surface's real size. A new Ghostty surface reports
    /// its default size (47 x 16 at 2x) for some 30 ms before the pane's; a
    /// size the terminal never really had must not leave the library (tmux
    /// would be resized to it and its program repaint at that width).
    func awaitFirstSize(_ id: String) {
        lock.lock()
        defer { lock.unlock() }
        if sizes[id] == nil { firstSizes[id] = FirstSize() }
    }

    /// The new surface has its real size (main thread, after its first
    /// layout in a window). Returns a held report to send now when it is that
    /// size already; otherwise the report that matches goes out when it
    /// comes (a terminal whose real size is Ghostty's default reports too).
    func expectFirstSize(_ id: String, _ size: GridSize) -> GridSize? {
        lock.lock()
        defer { lock.unlock() }
        guard var first = firstSizes[id] else { return nil }
        guard first.held != size else {
            firstSizes[id] = nil
            sizes[id] = size
            return size
        }
        first.expected = size
        firstSizes[id] = first
        return nil
    }

    /// Stop waiting (the matching report never came): the latest held size
    /// goes out, unless it is the one already reported.
    func endFirstSizeWait(_ id: String) -> GridSize? {
        lock.lock()
        defer { lock.unlock() }
        guard let first = firstSizes.removeValue(forKey: id), let held = first.held, held != sizes[id] else {
            return nil
        }
        sizes[id] = held
        return held
    }

    /// Whether `id`'s size reports wait for its first real size (inspection).
    func isAwaitingFirstSize(_ id: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return firstSizes[id] != nil
    }

    /// The swap is over: resize reports go through again. Returns a size to
    /// report when the terminal ended at another size than the last one
    /// reported (the pane was resized meanwhile).
    func unmuteResize(_ id: String) -> GridSize? {
        lock.lock()
        defer { lock.unlock() }
        muted.remove(id)
        guard let held = heldSizes.removeValue(forKey: id), held != sizes[id] else { return nil }
        sizes[id] = held
        return held
    }

    /// The last size a session's terminal reported.
    func size(of id: String) -> GridSize? {
        lock.lock()
        defer { lock.unlock() }
        return sizes[id]
    }

    /// The scrollback limit of a session's terminal surface (main thread),
    /// nil once the terminal is gone.
    func noteLimit(_ id: String, _ limit: Int?) {
        lock.lock()
        defer { lock.unlock() }
        limits[id] = limit
    }

    /// `raum_grid_seed_end`: the seed is complete. Returns its window, the
    /// session (to wait until Ghostty has parsed it) and what the user saw;
    /// nil when no seed was in progress.
    func endSeed(_ id: String) -> (generation: UInt64, session: InMemoryTerminalSession?, record: SeedRecord?)? {
        lock.lock()
        defer { lock.unlock() }
        if preparing[id] != nil {
            preparing[id]?.append(.end)
            return nil
        }
        return endLocked(id)
    }

    /// Caller holds the lock.
    private func endLocked(_ id: String) -> (generation: UInt64, session: InMemoryTerminalSession?, record: SeedRecord?)? {
        guard var gate = gates[id], let (out, generation) = gate.end() else { return nil }
        gates[id] = gate
        let session = sessions[id]
        if let session { for chunk in out { session.receive(chunk) } }
        return (generation, session, records[id])
    }

    /// The grid put the viewport back: synchronized output off and the held
    /// live output out, in order. Nothing for a window that is not current.
    func settleSeed(_ id: String, generation: UInt64) {
        lock.lock()
        defer { lock.unlock() }
        guard var gate = gates[id], let out = gate.settle(generation) else { return }
        store(gate, for: id)
        if let session = sessions[id] { for chunk in out { session.receive(chunk) } }
    }

    /// Give a window up (a watchdog): whatever was kept back goes out. True
    /// when `generation` was still in progress.
    @discardableResult
    func abandonSeed(_ id: String, generation: UInt64) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard var gate = gates[id], gate.generation == generation, gate.phase != .open else { return false }
        let out = gate.abandon()
        store(gate, for: id)
        if let session = sessions[id] { for chunk in out { session.receive(chunk) } }
        return true
    }

    /// Whether `generation` is the seed in progress for `id`, in `phase`.
    func seedIsCurrent(_ id: String, generation: UInt64, phase: SeedGate.Phase? = nil) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard let gate = gates[id], gate.generation == generation, gate.phase != .open else { return false }
        return phase.map { $0 == gate.phase } ?? true
    }

    /// Inspection for tests.
    func seedPhase(_ id: String) -> SeedGate.Phase {
        lock.lock()
        defer { lock.unlock() }
        return gates[id]?.phase ?? .open
    }

    /// Caller holds the lock. A gate back at `open` is dropped with its
    /// record; its generation only has to outlive the window.
    private func store(_ gate: SeedGate, for id: String) {
        if gate.phase == .open {
            gates[id] = nil
            records[id] = nil
        } else {
            gates[id] = gate
        }
    }

    /// Caller holds the lock. The session is gone: nothing to deliver.
    private func forgetSeedLocked(_ id: String) {
        gates[id] = nil
        records[id] = nil
        viewports[id] = nil
        preparing[id] = nil
        preparedRecords[id] = nil
        sizes[id] = nil
        muted.remove(id)
        heldSizes[id] = nil
        firstSizes[id] = nil
        limits[id] = nil
    }

    /// Start (or stop) noting output for `id`, for a search to recount.
    func watchOutput(_ id: String, _ watching: Bool) {
        lock.lock()
        defer { lock.unlock() }
        if watching {
            watched.insert(id)
        } else {
            watched.remove(id)
            marked.remove(id)
        }
    }

    /// Whether `id` received output since the last call. Any thread.
    func takeOutputMark(_ id: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return marked.remove(id) != nil
    }

    /// Whether `id` received output since a search last looked, without
    /// taking the mark. Any thread.
    func hasOutputMark(_ id: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return marked.contains(id)
    }

    /// Inspection for tests.
    func holds(_ id: String) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return sessions[id] != nil
    }

    var releasedCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return released.count
    }
}

let gridSessions = GridSessionRegistry()

/// A terminal's grid size in cells.
struct GridSize: Equatable {
    var columns: Int
    var rows: Int
}

/// Which links a terminal may open: web pages and mail. Anything else
/// (`file:`, custom schemes) stays shut.
enum LinkPolicy {
    static let schemes: Set<String> = ["http", "https", "mailto"]

    /// `raw` as a URL to open, or nil when it must not be opened.
    static func openableURL(_ raw: String) -> URL? {
        let text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, let url = URL(string: text),
              let scheme = url.scheme?.lowercased(), schemes.contains(scheme)
        else { return nil }
        if scheme == "mailto" { return url.absoluteString.count > "mailto:".count ? url : nil }
        guard let host = url.host, !host.isEmpty else { return nil }
        return url
    }
}

/// Opens a terminal's links in the system browser: the ones it reports —
/// Cmd+click on an OSC 8 hyperlink or on a URL Ghostty recognizes in the text
/// (its `open_url` action) — and the one under a plain click (`openLink`). Being the surface's open-URL delegate also tells Ghostty
/// the link is handled, so it never runs `open` on one itself.
@MainActor
final class TerminalLinkOpener: TerminalSurfaceOpenURLDelegate {
    /// How a link is opened (tests replace it).
    var open: (URL) -> Void = { NSWorkspace.shared.open($0) }

    func terminalDidRequestOpenURL(_ url: String, kind _: TerminalOpenURLKind) {
        guard let target = LinkPolicy.openableURL(url) else { return }
        open(target)
    }
}

/// What the clipboard holds for a paste (`ClipboardContent`), read off the
/// general pasteboard the way Ghostty's paste reads it: URLs (a copied file
/// pastes as its path) or a string are text; image data with neither is an
/// image-only clipboard (a screenshot).
@MainActor
enum Clipboard {
    static func content(_ pasteboard: NSPasteboard = .general) -> ClipboardContent {
        if pasteboard.canReadObject(forClasses: [NSURL.self], options: nil) { return .text }
        if let string = pasteboard.string(forType: .string), !string.isEmpty { return .text }
        if pasteboard.canReadObject(forClasses: [NSImage.self], options: nil) { return .imageOnly }
        return .empty
    }

    static func copy(_ text: String, to pasteboard: NSPasteboard = .general) {
        pasteboard.clearContents()
        pasteboard.setString(text, forType: .string)
    }
}

/// The terminal's delegate: links, the hovered link, the scrollbar and the
/// surface's lifecycle, handed to the terminal (the view holds its delegate
/// weakly, so the terminal keeps it).
@MainActor
final class GridTerminalObserver: TerminalSurfaceOpenURLDelegate, TerminalSurfaceHoverLinkDelegate,
    TerminalSurfaceScrollbarDelegate, TerminalSurfaceLifecycleDelegate
{
    let links: TerminalLinkOpener
    var onSurface: (TerminalSurface?) -> Void = { _ in }
    var onHoverLink: (String?) -> Void = { _ in }
    var onScrollbar: (TerminalScrollbar) -> Void = { _ in }

    init(links: TerminalLinkOpener) {
        self.links = links
    }

    func terminalDidRequestOpenURL(_ url: String, kind: TerminalOpenURLKind) {
        links.terminalDidRequestOpenURL(url, kind: kind)
    }

    func terminalDidUpdateHoverLink(_ url: String?) { onHoverLink(url) }
    func terminalDidUpdateScrollbar(_ scrollbar: TerminalScrollbar) { onScrollbar(scrollbar) }
    func terminalDidAttachSurface(_ surface: TerminalSurface) { onSurface(surface) }
    func terminalDidDetachSurface() { onSurface(nil) }
}

/// A surface being built for a terminal whose next seed needs another
/// scrollback limit (contract 8): its view, hidden under the terminal's, its
/// observer, and how far it got.
@MainActor
final class PendingSurface {
    let view: GridTerminalView
    let observer: GridTerminalObserver
    let limit: Int
    /// The terminal's size in cells when the surface was asked for.
    let expected: GridSize?
    var surface: TerminalSurface?
    var viewport: TerminalScrollbar?
    /// It reported the expected size (resize reports come before the
    /// terminal is resized, the next scrollbar report after).
    var sized = false
    private(set) var ready = false
    var onReady: (() -> Void)?
    /// Synchronized output ended on it: its next scrollbar report is a
    /// frame of the restored rows.
    var awaitingFrame = false

    init(view: GridTerminalView, observer: GridTerminalObserver, limit: Int, expected: GridSize?) {
        self.view = view
        self.observer = observer
        self.limit = limit
        self.expected = expected
    }

    /// The seed may go in.
    func markReady() {
        guard !ready else { return }
        ready = true
        let callback = onReady
        onReady = nil
        callback?()
    }
}

/// One native terminal of the grid: a Ghostty view bound to one session.
/// Lives as long as its session id is in the snapshot, whichever pane or tab
/// it is in; moves between panes with its tab.
@MainActor
final class GridTerminal {
    let sessionId: String
    /// The Ghostty view on screen. Replaced when a seed needs a surface with
    /// another scrollback limit (contract 8); read it, do not keep it.
    private(set) var view: GridTerminalView
    let session: InMemoryTerminalSession
    /// The view's delegate for links (the view holds it weakly).
    let links = TerminalLinkOpener()
    private var observer: GridTerminalObserver
    /// The scrollback limit of the view's surface (`ScrollbackTiers`).
    private(set) var limit: Int
    /// A surface being built for a seed that needs another limit.
    private var pending: PendingSurface?
    var pendingLimit: Int? { pending?.limit }
    /// The view being prepared (inspection for tests).
    var pendingView: GridTerminalView? { pending?.view }
    /// Swaps that waited for the new surface's frame, not the timeout
    /// (inspection for tests).
    private(set) var swapsAfterFrame = 0
    /// A pending surface was swapped in or given up: the grid updates the
    /// registry (limit, held resize reports) and drops unused apps.
    var onSurfaceSettled: (() -> Void)?
    /// A deep terminal sat at the bottom for `releaseDelay`: the backend may
    /// seed it at base depth again, which shrinks it (`history-release`).
    var onHistoryRelease: (() -> Void)?
    /// How long a deep terminal stays at the bottom before it says so.
    static var releaseDelay: TimeInterval = 180
    private var releaseTimer: DispatchWorkItem?
    private var releaseSent = false
    /// The history rows the last seed carried (0: unknown).
    private(set) var lastSeedRows: Int64 = 0
    /// Re-selecting a search's match after a seed takes one action per step
    /// from the nearer end; past this many it is not done (the selection is
    /// dropped and reported as none) rather than stall the main thread.
    static let maxReselectSteps = 500
    /// How long a new surface may take to reach the pane's size, and to show
    /// the restored rows, before the grid goes on without it.
    static let sizingTimeout: TimeInterval = 0.4
    static let frameTimeout: TimeInterval = 0.3
    /// How often the view was swapped for a new surface (inspection).
    private(set) var surfaceSwaps = 0
    /// Pending "the body stopped changing, fit the grid now".
    private var settle: DispatchWorkItem?
    /// Whether the terminal is the visible one of a shown pane.
    private(set) var isDisplayed = true
    /// The Ghostty surface, while the view has one.
    private(set) var surface: TerminalSurface?
    /// The link Ghostty reports under the pointer (an OSC 8 hyperlink, or a
    /// URL while Command is held).
    private(set) var hoveredLink: String?
    /// Whether the viewport is off the bottom (`scroll-state`).
    private(set) var scroll = ScrollState()
    /// Ghostty's latest scrollbar: where the viewport is, in rows.
    private(set) var viewport: TerminalScrollbar?
    /// The viewport left (true) or returned to (false) the bottom.
    var onScrollChange: ((Bool) -> Void)?
    /// Every scrollbar report (the registry keeps it for seeds).
    var onViewport: ((TerminalViewport) -> Void)?
    /// The user scrolled to the top of what the terminal holds: ask the
    /// backend for deeper history (`history-request`, contract 8), saying
    /// how many scrollback rows it holds above its screen and how many a
    /// seed into it can carry at most.
    var onHistoryRequest: ((_ rows: UInt64, _ maxRows: Int) -> Void)?
    /// The search's count or selection changed without a call asking
    /// (after a seed).
    var onSearchUpdate: ((SearchState) -> Void)?
    /// When to ask for deeper history.
    private(set) var history = HistoryTrigger()
    /// When the user last scrolled or pressed a key in this terminal.
    private var lastUserScroll: TimeInterval = -.infinity
    /// The seed window in progress, from `raum_grid_seed_begin` to the
    /// viewport being put back (contract 8).
    private(set) var seedGeneration: UInt64?
    var isSeeding: Bool { seedGeneration != nil }
    /// How often a seed's viewport was put back (inspection for tests).
    private(set) var seedRestores = 0
    /// The search in this terminal, if any (`raum_grid_search`).
    private(set) var search: SearchState?
    /// A search's first selection waits for Ghostty to have matches.
    /// Steps made before it are queued behind it, in order: performing them
    /// earlier would find no matches yet and leave the reported index off
    /// from Ghostty's selection.
    private var pendingNavigation: (work: DispatchWorkItem, navigations: [SearchNavigation])?
    /// Whether a new search's first selection is still waiting (inspection).
    var hasPendingSelection: Bool { pendingNavigation != nil }
    /// How long a new search waits before selecting its newest match:
    /// Ghostty's search thread finds matches after `search:` returns.
    static let firstSelectionDelay: TimeInterval = 0.1
    /// A recount waits this many times as long as the last one took.
    static let recountBackoff: TimeInterval = 20
    private var nextRecount: TimeInterval = 0

    /// Whether an open search may be counted again now.
    /// Not while a first selection waits: Ghostty selects an end of the
    /// matches it has when that fires, so a count in between would move the
    /// index away from it (`settleFirstSelection` counts then instead).
    func mayRecount(now: TimeInterval = CACurrentMediaTime()) -> Bool {
        pendingNavigation == nil && now >= nextRecount
    }

    /// `controller` nil: Ghostty is not asked for a surface now (the grid's
    /// test gate); `controllerSource` gives the app to retry with.
    init(
        sessionId: String, session: InMemoryTerminalSession, controller: TerminalController?, size: CGSize,
        limit: Int = TerminalScrollback.limitBytes,
        controllerSource: @escaping (Int) -> TerminalController? = { _ in nil }
    ) {
        self.sessionId = sessionId
        self.session = session
        self.limit = limit
        self.controllerSource = controllerSource
        observer = GridTerminalObserver(links: links)
        view = GridTerminalView(frame: CGRect(origin: .zero, size: size))
        view.configuration = TerminalSurfaceOptions(backend: .inMemory(session))
        view.delegate = observer
        attach(observer)
        view.onSelectionReleased = { [weak self] in self?.copySelection() }
        view.onClick = { [weak self] event in self?.openLink(under: event) }
        view.onUserScroll = { [weak self] in self?.noteUserScroll() }
        view.controller = controller
    }

    /// The terminal's first surface has its real size (after its first
    /// layout in a window): the grid may report sizes from now on.
    var onSurfaceSized: ((GridSize) -> Void)?

    /// Route an observer's reports to this terminal.
    private func attach(_ observer: GridTerminalObserver) {
        observer.onSurface = { [weak self] surface in
            guard let self else { return }
            let first = self.surface == nil && surface != nil && self.onSurfaceSized != nil
            self.surface = surface
            if let surface {
                self.surfaceBuilt()
                // Ghostty starts a surface focused, and the view only tells
                // it otherwise when the first responder or the key window
                // changes: without this every pane blinks a cursor after
                // launch until it was clicked once.
                if let raw = GhosttyText.rawSurface(of: surface) {
                    let view = self.view
                    ghostty_surface_set_focus(raw, view.window?.firstResponder === view && view.window?.isKeyWindow == true)
                }
            }
            guard first else { return }
            // The surface is sized right after it attaches, in the same
            // call; read its size on the next turn.
            DispatchQueue.main.async { [weak self] in
                MainActor.assumeIsolated {
                    guard let self, let size = self.gridSize, let report = self.onSurfaceSized else { return }
                    self.onSurfaceSized = nil
                    report(size)
                }
            }
        }
        observer.onHoverLink = { [weak self] url in self?.hoveredLink = url }
        observer.onScrollbar = { [weak self] bar in self?.scrollbarChanged(bar) }
    }

    /// The terminal's grid in cells, from its surface.
    var gridSize: GridSize? {
        guard let surface, let raw = GhosttyText.rawSurface(of: surface) else { return nil }
        let size = ghostty_surface_size(raw)
        guard size.columns > 0, size.rows > 0 else { return nil }
        return GridSize(columns: Int(size.columns), rows: Int(size.rows))
    }

    /// Ghostty's scrollbar moved (the viewport scrolled or content grew).
    func scrollbarChanged(_ bar: TerminalScrollbar, now: TimeInterval = CACurrentMediaTime()) {
        viewport = bar
        let rows = TerminalViewport(total: bar.total, offset: bar.offset, length: bar.len)
        onViewport?(rows)
        let userScrolled = now - lastUserScroll <= HistoryTrigger.userScrollWindow
        if history.update(rows, userScrolled: userScrolled, now: now), isDisplayed {
            let maxRows = ScrollbackTiers.maxSeedRows(
                columns: gridSize?.columns ?? 80, screenRows: Int(rows.length)
            )
            onHistoryRequest?(rows.total - rows.length, maxRows)
        }
        updateRelease()
        guard let up = scroll.update(total: bar.total, offset: bar.offset, length: bar.len) else { return }
        onScrollChange?(up)
    }

    /// `history-release`: a terminal on a deep surface whose viewport stays
    /// at the bottom for `releaseDelay` says so once (again only after it
    /// left the bottom), so the backend can seed it at base depth and the
    /// surface shrinks back.
    private func updateRelease() {
        let atBottom = viewport.map { $0.offset &+ $0.len >= $0.total } ?? true
        if !atBottom { releaseSent = false }
        guard limit > ScrollbackTiers.base, ScrollbackTiers.releasable(lastSeedRows: lastSeedRows), atBottom,
              !releaseSent
        else {
            releaseTimer?.cancel()
            releaseTimer = nil
            return
        }
        guard releaseTimer == nil else { return }
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.releaseTimer = nil
                let still = self.viewport.map { $0.offset &+ $0.len >= $0.total } ?? true
                guard self.limit > ScrollbackTiers.base, ScrollbackTiers.releasable(lastSeedRows: self.lastSeedRows),
                      still, !self.releaseSent, self.isDisplayed,
                      !self.isSeeding, self.pending == nil
                else {
                    self.updateRelease()
                    return
                }
                self.releaseSent = true
                self.onHistoryRelease?()
            }
        }
        releaseTimer = work
        DispatchQueue.main.asyncAfter(deadline: .now() + GridTerminal.releaseDelay, execute: work)
    }

    /// The user scrolled (wheel, trackpad, a key, `scroll-to-top`): viewport
    /// moves in the next moments are theirs.
    func noteUserScroll(now: TimeInterval = CACurrentMediaTime()) {
        lastUserScroll = now
    }

    // MARK: Seeds (contract 8)

    /// A seed is about to replace the content (`raum_grid_seed_begin`). Until
    /// its viewport is put back, wheel and trackpad scrolls wait (they are
    /// replayed after, so momentum carries on from the same rows), nothing
    /// asks for history, and a search's first selection is left to the
    /// restore.
    func seedBegan(_ generation: UInt64) {
        seedGeneration = generation
        history.seedStarted()
        view.holdsScrolls = true
        cancelPendingNavigation()
    }

    /// The seed has been parsed (synchronized output still on, so the old
    /// frame is on screen). Put the viewport back where the user had it —
    /// the same number of rows above the bottom — re-run an
    /// open search and select its match again, wait until Ghostty shows those
    /// rows, then `finish` (which ends synchronized output and lets the held
    /// output through).
    func restoreAfterSeed(_ generation: UInt64, record: SeedRecord?, finish: @escaping () -> Void) {
        if let current = seedGeneration, current != generation {
            // A newer seed began since: its restore finishes.
            return
        }
        seedGeneration = generation
        if let rows = record?.rows, rows > 0 { lastSeedRows = rows }
        // What the user sees is the last frame before the seed froze it, and
        // that frame's scrollbar is the latest report (Ghostty reports none
        // while synchronized output is on). It is at least as fresh as the
        // record taken at begin on the backend's thread: a wheel scroll in
        // between would otherwise be undone. The rows read at begin only
        // tell when the restore has landed, so they count only if the
        // viewport is still the one they were read in.
        let seen = viewport.map { TerminalViewport(total: $0.total, offset: $0.offset, length: $0.len) }
            ?? record?.viewport
        let rowsBelow = seen?.rowsBelow ?? 0
        let expected = seen == record?.viewport ? record?.text : nil
        // A seed that needed another scrollback limit went into the new
        // surface, still hidden under the view: restore there.
        let target = pending?.view ?? view
        let targetSurface = pending?.surface ?? surface
        var steps: (navigation: SearchNavigation, steps: Int)?
        if var state = search {
            cancelPendingNavigation()
            // RIS broke Ghostty's search (stepping after a reset sticks on
            // the newest match): start it again over the new content.
            target.performBindingAction("end_search")
            target.performBindingAction("search:\(state.query)")
            if let total = countMatches(state.query, on: targetSurface) { state.reseeded(total) }
            if state.counted, state.index >= 0 {
                if let walk = state.reselection(maxSteps: GridTerminal.maxReselectSteps) {
                    steps = walk
                } else {
                    state.deselect()
                }
            }
            search = state
            onSearchUpdate?(state)
        }
        let reselect = steps?.steps ?? 0
        let navigation = steps?.navigation ?? .next
        let land = { [weak self] in
            guard let self, seedGeneration == generation else { return }
            // Selecting a match scrolls it to the top of the viewport; the
            // restore below puts the viewport back over it.
            for _ in 0 ..< reselect { target.performBindingAction(navigation.action) }
            let needsWait = rowsBelow > 0 || reselect > 0
            let before = needsWait ? session.readViewportText() : nil
            for action in SeedRestore.actions(rowsBelow: rowsBelow) { target.performBindingAction(action) }
            guard needsWait else {
                completeSeed(generation, finish: finish)
                return
            }
            awaitLanding(generation, expected: expected, before: before, attempt: 0, finish: finish)
        }
        if reselect > 0 {
            DispatchQueue.main.asyncAfter(deadline: .now() + GridTerminal.firstSelectionDelay) {
                MainActor.assumeIsolated { land() }
            }
        } else {
            land()
        }
    }

    /// The scroll actions run on Ghostty's IO thread: look until the
    /// viewport shows the rows again (or has at least moved), then finish.
    private func awaitLanding(
        _ generation: UInt64, expected: String?, before: String?, attempt: Int, finish: @escaping () -> Void
    ) {
        guard seedGeneration == generation else { return }
        let current = session.readViewportText()
        if attempt >= SeedRestore.maxPolls || SeedRestore.landed(current: current, expected: expected, before: before) {
            completeSeed(generation, finish: finish)
            return
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + SeedRestore.pollInterval) { [weak self] in
            MainActor.assumeIsolated {
                self?.awaitLanding(generation, expected: expected, before: before, attempt: attempt + 1, finish: finish)
            }
        }
    }

    private func completeSeed(_ generation: UInt64, finish: () -> Void) {
        guard seedGeneration == generation else { return }
        seedGeneration = nil
        seedRestores += 1
        if let next = pending, next.surface != nil {
            // The seed went into a new surface: end synchronized output
            // there, and swap it in once it has built a frame of the
            // restored rows (its next scrollbar report), or after
            // `frameTimeout`.
            next.awaitingFrame = true
            finish()
            DispatchQueue.main.asyncAfter(deadline: .now() + GridTerminal.frameTimeout) { [weak self, weak next] in
                MainActor.assumeIsolated {
                    guard let self, let next, self.pending === next else { return }
                    self.swapToPending()
                }
            }
            return
        }
        // The waiting scrolls first, while synchronized output still hides
        // them, so the first new frame already carries the momentum.
        view.releaseScrolls()
        finish()
        history.seedLanded(now: CACurrentMediaTime())
        updateRelease()
    }

    // MARK: A surface with another scrollback limit (contract 8)

    /// Build a surface with `limit` of scrollback for the seed about to
    /// come: a second view on the same session, hidden under this one. The
    /// session's output goes to it from now on; the screen keeps showing the
    /// old surface's last frame, which still takes keys and the pointer.
    /// Scrolls wait from here. `ready` runs once the new terminal has the
    /// pane's size (so the seed is parsed at the right width), after
    /// `sizingTimeout` at the latest, or at once when it cannot be built.
    func prepareSurface(limit: Int, controller: TerminalController?, ready: @escaping () -> Void) {
        guard pending == nil else {
            // A swap is still finishing: the seed goes to that surface.
            ready()
            return
        }
        guard let host = view.superview, view.window != nil else {
            onSurfaceSettled?()
            ready()
            return
        }
        let next = GridTerminalView(frame: view.frame)
        let nextObserver = GridTerminalObserver(links: links)
        let state = PendingSurface(view: next, observer: nextObserver, limit: limit, expected: gridSize)
        state.onReady = ready
        nextObserver.onSurface = { [weak state] surface in state?.surface = surface }
        nextObserver.onScrollbar = { [weak self, weak state] bar in
            guard let self, let state, self.pending === state else { return }
            self.pendingScrollbar(bar)
        }
        next.configuration = TerminalSurfaceOptions(backend: .inMemory(session))
        next.delegate = nextObserver
        next.isHidden = true
        next.controller = controller
        pending = state
        history.seedStarted()
        view.holdsScrolls = true
        host.addSubview(next, positioned: .below, relativeTo: view)
        guard let built = state.surface else {
            // Not built (Ghostty refused it): the seed goes to the old one,
            // which keeps working at its limit; the next request tries again.
            NSLog("%@", "RaumTerm: no deeper surface for \(sessionId) (\(limit) bytes); keeping the current one")
            pending = nil
            retire(next, observer: nextObserver)
            onSurfaceSettled?()
            ready()
            return
        }
        // Ghostty starts a surface focused; this one is not first responder
        // yet. Set it now so its frames carry the cursor the old one shows
        // (the swap hands the keyboard over if the old view had it).
        if let raw = GhosttyText.rawSurface(of: built) {
            ghostty_surface_set_focus(raw, view.window?.firstResponder === view && view.window?.isKeyWindow == true)
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + GridTerminal.sizingTimeout) { [weak self, weak state] in
            MainActor.assumeIsolated {
                guard let self, let state, self.pending === state else { return }
                state.markReady()
            }
        }
    }

    /// A resize report the new surface made while its reports are held
    /// back: the first is Ghostty's default size, then the pane's.
    func pendingResized(_ size: GridSize) {
        guard let pending, !pending.ready else { return }
        if pending.expected == nil || pending.expected == size { pending.sized = true }
    }

    /// The new surface's scrollbar. Once it has reported the pane's size,
    /// its first report at that height means its terminal has been resized:
    /// the seed may go in. After the seed, its first report is a frame of
    /// the restored rows: swap it in.
    ///
    /// Both act on the next main-queue turn: this runs inside Ghostty's
    /// action callback, which holds the renderer's lock, and drawing from
    /// here would take it again (a recursive-lock abort, seen in the tests).
    private func pendingScrollbar(_ bar: TerminalScrollbar) {
        guard let pending else { return }
        pending.viewport = bar
        if !pending.ready, pending.sized, pending.expected.map({ bar.len == UInt64($0.rows) }) ?? true {
            DispatchQueue.main.async { [weak pending] in
                MainActor.assumeIsolated { pending?.markReady() }
            }
        }
        if pending.awaitingFrame {
            DispatchQueue.main.async { [weak self, weak pending] in
                MainActor.assumeIsolated {
                    guard let self, let pending, self.pending === pending else { return }
                    self.swapsAfterFrame += 1
                    self.swapToPending()
                }
            }
        }
    }

    /// Show the new surface instead of the old one, in one transaction:
    /// a frame of the restored rows is drawn into its layer first, so the
    /// screen goes from the old frame to the same rows on the new surface.
    private func swapToPending() {
        guard let next = pending else { return }
        pending = nil
        let old = view
        let oldObserver = observer
        if let surface = next.surface, let raw = GhosttyText.rawSurface(of: surface) {
            ghostty_surface_draw(raw)
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if let host = old.superview, next.view.superview !== host {
            host.addSubview(next.view, positioned: .below, relativeTo: old)
        }
        next.view.frame = old.frame
        next.view.adoptCallbacks(from: old)
        next.view.isHidden = old.isHidden
        next.view.setSurfaceVisible(isDisplayed && !isMasked)
        let hadKeyboard = old.window?.firstResponder === old
        view = next.view
        observer = next.observer
        attach(observer)
        surface = next.surface
        limit = next.limit
        if let bar = next.viewport { viewport = bar }
        hoveredLink = nil
        if hadKeyboard { view.window?.makeFirstResponder(view) }
        let held = old.takeHeldScrolls()
        retire(old, observer: oldObserver)
        CATransaction.commit()
        view.replayScrolls(held)
        surfaceSwaps += 1
        releaseSent = false
        history.seedLanded(now: CACurrentMediaTime())
        onSurfaceSettled?()
        updateRelease()
    }

    /// Take a view off screen and free its surface. Its observer goes quiet
    /// first: the surface it reports about is not the terminal's any more.
    private func retire(_ old: GridTerminalView, observer oldObserver: GridTerminalObserver) {
        oldObserver.onSurface = { _ in }
        oldObserver.onHoverLink = { _ in }
        oldObserver.onScrollbar = { _ in }
        old.onContextMenu = nil
        old.onSelectionReleased = nil
        old.onClick = nil
        old.onUserScroll = nil
        old.dropScrolls()
        if old.window?.firstResponder === old { old.window?.makeFirstResponder(nil) }
        old.removeFromSuperview()
        old.delegate = nil
        // The session moved to the new surface, so freeing this one leaves
        // the session alone (the package clears only a matching surface).
        old.controller = nil
    }

    /// The seed window was given up (a watchdog): stop waiting. A surface
    /// being built for it already gets the session's output (and has the
    /// seed): show it, so exactly one surface is live — the one the output
    /// goes to and the keys come from. One that was never built is dropped.
    func seedAbandoned(_ generation: UInt64) {
        guard seedGeneration == generation else { return }
        seedGeneration = nil
        if let next = pending {
            if next.surface != nil {
                swapToPending()
                return
            }
            pending = nil
            retire(next.view, observer: next.observer)
            onSurfaceSettled?()
        }
        view.releaseScrolls()
        history.seedLanded(now: CACurrentMediaTime())
        updateRelease()
    }

    // MARK: Input and actions

    /// Bytes for the session as if typed (a rewritten key), and the viewport
    /// back at the bottom as typing brings it.
    ///
    /// They go through the surface's own input path (Ghostty's `text:`
    /// action), which queues them on its IO thread behind the keys already
    /// typed: typed keys reach the session from that thread a moment later
    /// (`HostManaged.queueWrite`, then a hop to the main thread), so writing
    /// these straight to the session could put a Shift+Enter ahead of the
    /// text typed just before it and submit a prompt without its last
    /// characters. Straight to the session only when there is no surface.
    func type(_ bytes: [UInt8]) {
        if surface == nil || !view.performBindingAction(TerminalKeys.textAction(bytes)) {
            session.sendInput(Data(bytes))
        }
        view.performBindingAction(TerminalAction.scrollToBottom.bindingAction)
    }

    /// Run a context-menu or command action. A paste into a harness pane
    /// whose clipboard holds only an image sends Ctrl+V instead, so the
    /// harness reads the image itself.
    func perform(_ action: TerminalAction, kind: TerminalKind) {
        if action == .paste, kind.isAgent, Clipboard.content() == .imageOnly {
            type(TerminalKeys.imagePaste)
            return
        }
        // The body menu's Scroll to Top is the user's scroll: arriving at the
        // top that way asks for deeper history too.
        if action == .scrollToTop { noteUserScroll() }
        view.performBindingAction(action.bindingAction)
    }

    var hasSelection: Bool { surface?.hasSelection() ?? false }

    /// Copy-on-select: the selection to the clipboard, unless it is blank.
    func copySelection() {
        guard let surface, surface.hasSelection() else { return }
        let text = surface.readSelection()
        guard CopyOnSelect.shouldCopy(text), let text else { return }
        Clipboard.copy(text, to: selectionPasteboard)
    }

    /// Where copy-on-select writes (tests use their own pasteboard).
    var selectionPasteboard: NSPasteboard = .general

    /// The link at a point of the view (top-left origin, points): the one
    /// Ghostty reports hovered, else a URL in the row under the point.
    func link(at point: CGPoint) -> String? {
        if let hoveredLink, let url = LinkPolicy.openableURL(hoveredLink) { return url.absoluteString }
        guard let surface, let raw = GhosttyText.rawSurface(of: surface) else { return nil }
        let scale = view.window?.backingScaleFactor ?? view.layer?.contentsScale ?? 2
        guard let cell = GhosttyText.cell(raw, at: point, scale: scale),
              let row = GhosttyText.viewportRow(raw, row: cell.row),
              let found = TerminalLinks.link(in: row, column: cell.column)
        else { return nil }
        return LinkPolicy.openableURL(found)?.absoluteString
    }

    /// A plain click: the link under it, if any, opens in the browser. The
    /// press itself still went to Ghostty (and to a program tracking the
    /// mouse); a drag never gets here, so selecting a link's text opens
    /// nothing.
    private func openLink(under event: NSEvent) {
        let local = view.convert(event.locationInWindow, from: nil)
        let topLeft = CGPoint(x: local.x, y: view.isFlipped ? local.y : view.bounds.height - local.y)
        guard let link = link(at: topLeft), let url = LinkPolicy.openableURL(link) else { return }
        links.open(url)
    }

    /// The viewport's rows as text, top first, and a cell's size in points
    /// (the run buttons of suggested commands); nil when the surface cannot
    /// be read.
    func viewportText() -> (rows: [String], cell: CGSize)? {
        guard let surface, let raw = GhosttyText.rawSurface(of: surface),
              let screen = GhosttyText.viewportRows(raw)
        else { return nil }
        let scale = view.window?.backingScaleFactor ?? view.layer?.contentsScale ?? 2
        return (screen.rows, CGSize(width: screen.cellPixels.width / scale, height: screen.cellPixels.height / scale))
    }

    // MARK: Search

    /// Matches of `query` in the scrollback and screen, nil when the text
    /// cannot be read.
    func countMatches(_ query: String, on target: TerminalSurface? = nil) -> Int? {
        guard let surface = target ?? surface, let raw = GhosttyText.rawSurface(of: surface),
              let text = GhosttyText.screenBytes(raw)
        else { return nil }
        return SearchMatcher.count(of: query, in: text)
    }

    /// One `raum_grid_search` call: highlight every match of `query` with
    /// Ghostty's search, select one (which scrolls it into view), and return
    /// the state to report. An empty or nil query ends the search.
    func runSearch(_ query: String?, step: SearchStep) -> SearchState? {
        guard let query, !query.isEmpty else {
            endSearch()
            return nil
        }
        if step == .start || search?.query != query {
            cancelPendingNavigation()
            // A new search starts with nothing selected; restarting the same
            // query brings the selection back to the newest match.
            if search != nil { view.performBindingAction("end_search") }
            view.performBindingAction("search:\(query)")
            var state = SearchState(query: query, total: countMatches(query))
            if let move = state.step(step == .newer ? .newer : .start) {
                scheduleFirstSelection(move.navigation)
            }
            search = state
            return state
        }
        guard var state = search else { return nil }
        switch state.step(step) {
        case let .navigate(navigation):
            if pendingNavigation != nil {
                pendingNavigation?.navigations.append(navigation)
            } else {
                view.performBindingAction(navigation.action)
            }
        case let .wrap(navigation):
            // Ghostty's search stops at its ends: start it again, nothing
            // selected, and select the other end once it has its matches
            // (steps made meanwhile queue behind that, as for a new search).
            cancelPendingNavigation()
            view.performBindingAction("end_search")
            view.performBindingAction("search:\(query)")
            scheduleFirstSelection(navigation)
        case nil:
            break
        }
        search = state
        return state
    }

    /// Count again after the text changed; the new state when it differs.
    /// A count reads the whole scrollback on the main thread under Ghostty's
    /// terminal lock (measured in a release build: 5 ms at 10,000 rows,
    /// 12 ms at the base's ~22,000, 58 ms at 100,000), so the next one waits
    /// `recountBackoff` times as long as this one took: a deep terminal is
    /// recounted about once a second, never more than ~5 % of the main thread.
    func recountSearch(now: TimeInterval = CACurrentMediaTime()) -> SearchState? {
        let start = CACurrentMediaTime()
        defer { nextRecount = now + (CACurrentMediaTime() - start) * GridTerminal.recountBackoff }
        guard var state = search, let total = countMatches(state.query) else { return nil }
        let before = state
        state.recount(total)
        guard state != before else { return nil }
        search = state
        return state
    }

    /// Clear the highlights.
    func endSearch() {
        cancelPendingNavigation()
        guard search != nil else { return }
        search = nil
        view.performBindingAction("end_search")
    }

    private func scheduleFirstSelection(_ navigation: SearchNavigation) {
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated {
                guard let self, let pending = self.pendingNavigation else { return }
                self.pendingNavigation = nil
                for step in pending.navigations { self.view.performBindingAction(step.action) }
                self.settleFirstSelection(pending.navigations)
            }
        }
        pendingNavigation = (work, [navigation])
        DispatchQueue.main.asyncAfter(deadline: .now() + GridTerminal.firstSelectionDelay, execute: work)
    }

    /// The first selection (and the steps queued behind it) ran over the
    /// matches Ghostty has now. If output arrived while it waited, count
    /// again and put the index where those navigations put Ghostty's
    /// selection, and report it when it changed. The output mark stays for
    /// the periodic recount, which only shifts by what arrives later.
    private func settleFirstSelection(_ navigations: [SearchNavigation]) {
        guard var state = search, state.counted, gridSessions.hasOutputMark(sessionId),
              let total = countMatches(state.query)
        else { return }
        let before = state
        state.landed(total: total, navigations: navigations)
        guard state != before else { return }
        search = state
        onSearchUpdate?(state)
    }

    private func cancelPendingNavigation() {
        pendingNavigation?.work.cancel()
        pendingNavigation = nil
    }

    /// Put the terminal in `body` (a flipped view), pinned to its top-left.
    func host(in body: NSView) {
        guard view.superview !== body else { return }
        let wasFirstResponder = view.window?.firstResponder === view
        view.removeFromSuperview()
        view.setFrameOrigin(.zero)
        body.addSubview(view)
        if let pending {
            pending.view.removeFromSuperview()
            pending.view.setFrameOrigin(.zero)
            body.addSubview(pending.view, positioned: .below, relativeTo: view)
        }
        if wasFirstResponder { view.window?.makeFirstResponder(view) }
    }

    /// Shown terminals render; hidden ones keep their state but stop drawing.
    func setDisplayed(_ displayed: Bool) {
        guard displayed != isDisplayed else { return }
        isDisplayed = displayed
        view.isHidden = !displayed
        view.setSurfaceVisible(displayed && !isMasked)
    }

    /// Under a dragged pane's mock card: it stops drawing but keeps its size,
    /// its state and the keyboard (it is covered, not hidden, so AppKit does
    /// not move the first responder), and comes back without a refit.
    private(set) var isMasked = false

    func setMasked(_ masked: Bool) {
        guard masked != isMasked else { return }
        isMasked = masked
        view.setSurfaceVisible(isDisplayed && !masked)
    }

    /// What the terminal shows now, as a still layer laid out exactly like
    /// its surface (same place, size and orientation): the frame Ghostty
    /// presented last. A refit makes Ghostty draw into new surfaces, so the
    /// still keeps the old picture while the terminal repaints at its new
    /// size. Nil while nothing is drawn (hidden, masked, no frame yet).
    func stillLayer() -> CALayer? {
        guard isDisplayed, !isMasked, let layer = view.layer, let contents = layer.contents,
              layer.bounds.width > 0, layer.bounds.height > 0
        else { return nil }
        let still = CALayer()
        still.actions = ["contents": NSNull(), "opacity": NSNull(), "bounds": NSNull(),
                         "position": NSNull(), "transform": NSNull()]
        still.anchorPoint = layer.anchorPoint
        still.position = layer.position
        still.bounds = layer.bounds
        still.isGeometryFlipped = layer.isGeometryFlipped
        still.contentsScale = layer.contentsScale
        still.contentsGravity = layer.contentsGravity
        still.isOpaque = layer.isOpaque
        still.contents = contents
        return still
    }

    /// Resize the grid to `size` now (one refit, one repaint).
    func fit(to size: CGSize) {
        settle?.cancel()
        settle = nil
        let target = CGRect(origin: .zero, size: size)
        if let pending, pending.view.frame != target { pending.view.frame = target }
        if view.frame != target {
            view.frame = target
        } else {
            view.fitToSize()
        }
    }

    /// Keep the current grid size while the body keeps changing, and fit once
    /// it has held still for `settleDelay` (divider drags, window resizes).
    func fitWhenSettled(to body: NSView) {
        settle?.cancel()
        let work = DispatchWorkItem { [weak self, weak body] in
            MainActor.assumeIsolated {
                guard let self, let body else { return }
                self.settle = nil
                self.fit(to: body.bounds.size)
            }
        }
        settle = work
        DispatchQueue.main.asyncAfter(deadline: .now() + settleDelay, execute: work)
    }

    // MARK: A surface Ghostty refused (contract 9)

    /// The app a retry builds with, for a scrollback limit.
    private let controllerSource: (Int) -> TerminalController?
    private(set) var surfaceRetry = SurfaceRetry()
    private var retryWork: DispatchWorkItem?
    /// No surface although one was due: the attempt failed. Reported with
    /// the delay before the next one, and Ghostty's reason when its log
    /// has one.
    var onSurfaceFailed: ((SurfaceFailure) -> Void)?
    /// A surface was built after failures.
    var onSurfaceRecovered: (() -> Void)?

    /// Whether Ghostty had its chance to build a surface: the view is in a
    /// window and has a usable size (a hidden pane's zero size defers it).
    private var surfaceDue: Bool {
        view.window != nil && view.bounds.width >= 1 && view.bounds.height >= 1
    }

    /// Whether a retry is scheduled (inspection for tests).
    var awaitsSurfaceRetry: Bool { retryWork != nil }

    /// The latest failure reported, while one is.
    private var lastFailure: SurfaceFailure?
    /// The reason last written to the system log (a long wait logs only
    /// changes and every tenth attempt).
    private var loggedReason: String?
    /// When the attempt in progress began: Ghostty logs its refusal between
    /// this and `checkSurface`.
    private var attemptStarted = Date()

    /// After the view was hosted: a due surface that does not exist failed;
    /// report it and try again later.
    func checkSurface() {
        guard surface == nil, retryWork == nil, surfaceDue else { return }
        let awake = DisplayState.awake()
        let delay = surfaceRetry.failed(displaysAwake: awake)
        let attempt = surfaceRetry.failures
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.retrySurface() }
        }
        retryWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
        let failure = SurfaceFailure(attempt: attempt, retryIn: delay, ghosttyError: nil, displaysAwake: awake)
        report(failure)
        // No display active: that is the reason, whatever the log says, so
        // it is not read (seconds of work per attempt).
        guard awake else { return }
        // Ghostty's error for this attempt is in its log; once read, this
        // failure is reported again with it.
        let window = attemptStarted.addingTimeInterval(-0.01) ... Date().addingTimeInterval(0.01)
        GhosttyLog.surfaceError(in: window) { [weak self] error in
            guard let self, let error, retryWork != nil, lastFailure == failure else { return }
            report(SurfaceFailure(attempt: attempt, retryIn: delay, ghosttyError: error))
        }
    }

    private func report(_ failure: SurfaceFailure) {
        lastFailure = failure
        if failure.attempt == 1 || failure.attempt.isMultiple(of: 10) || failure.reason != loggedReason {
            loggedReason = failure.reason
            NSLog("%@", "RaumTerm: no surface for \(sessionId) (attempt \(failure.attempt), \(failure.reason), "
                + "Ghostty: \(failure.detail ?? "no error read")); retrying in \(failure.retryInMs) ms")
        }
        onSurfaceFailed?(failure)
    }

    /// The displays woke: try a refused surface again now, with short waits
    /// again after that.
    func displaysWoke() {
        guard retryWork != nil else { return }
        retryWork?.cancel()
        surfaceRetry.displaysWoke()
        retrySurface()
    }

    private func retrySurface() {
        retryWork = nil
        guard surface == nil else { return }
        attemptStarted = Date()
        if view.controller == nil {
            view.controller = controllerSource(limit)
        } else {
            view.fitToSize()
        }
        checkSurface()
    }

    private func surfaceBuilt() {
        retryWork?.cancel()
        retryWork = nil
        lastFailure = nil
        loggedReason = nil
        if surfaceRetry.built() { onSurfaceRecovered?() }
    }

    /// Remove the view and free its Ghostty surface now (its screen, its
    /// scrollback), not whenever the view happens to be deallocated. A
    /// viewport that was scrolled up reports it is back at the bottom (a
    /// recreated terminal starts there).
    func tearDown() {
        settle?.cancel()
        settle = nil
        retryWork?.cancel()
        retryWork = nil
        onSurfaceFailed = nil
        onSurfaceRecovered = nil
        cancelPendingNavigation()
        search = nil
        seedGeneration = nil
        releaseTimer?.cancel()
        releaseTimer = nil
        if let pending {
            self.pending = nil
            retire(pending.view, observer: pending.observer)
        }
        onSurfaceSettled = nil
        onHistoryRelease = nil
        view.dropScrolls()
        if let bottom = scroll.reset() { onScrollChange?(bottom) }
        onScrollChange = nil
        onViewport = nil
        onHistoryRequest = nil
        onSearchUpdate = nil
        view.onUserScroll = nil
        view.onContextMenu = nil
        view.onSelectionReleased = nil
        view.onClick = nil
        if view.window?.firstResponder === view {
            view.window?.makeFirstResponder(nil)
        }
        view.removeFromSuperview()
        view.delegate = nil
        // Without a controller the view frees its surface and builds none.
        view.controller = nil
    }
}
