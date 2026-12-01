import AppKit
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

    func setFactory(_ factory: (@Sendable (String) -> InMemoryTerminalSession)?) {
        lock.lock()
        defer { lock.unlock() }
        self.factory = factory
    }

    /// The session for output. Creates an unclaimed one when needed.
    func sessionForOutput(_ id: String) -> InMemoryTerminalSession? {
        lock.lock()
        defer { lock.unlock() }
        if let session = sessions[id] { return session }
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
    }

    /// Drop the session and its buffered output, and ignore output for it
    /// until a snapshot names it again.
    func release(_ id: String) {
        lock.lock()
        defer { lock.unlock() }
        sessions[id] = nil
        unclaimed.removeAll { $0 == id }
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

/// One native terminal of the grid: a Ghostty view bound to one session.
/// Lives as long as its session id is in the snapshot, whichever pane or tab
/// it is in; moves between panes with its tab.
@MainActor
final class GridTerminal {
    let sessionId: String
    let view: TerminalView
    /// Pending "the body stopped changing, fit the grid now".
    private var settle: DispatchWorkItem?
    /// Whether the terminal is the visible one of a shown pane.
    private(set) var isDisplayed = true

    init(sessionId: String, session: InMemoryTerminalSession, controller: TerminalController, size: CGSize) {
        self.sessionId = sessionId
        view = TerminalView(frame: CGRect(origin: .zero, size: size))
        view.configuration = TerminalSurfaceOptions(backend: .inMemory(session))
        view.controller = controller
    }

    /// Put the terminal in `body` (a flipped view), pinned to its top-left.
    func host(in body: NSView) {
        guard view.superview !== body else { return }
        let wasFirstResponder = view.window?.firstResponder === view
        view.removeFromSuperview()
        view.setFrameOrigin(.zero)
        body.addSubview(view)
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

    /// Resize the grid to `size` now (one refit, one repaint).
    func fit(to size: CGSize) {
        settle?.cancel()
        settle = nil
        let target = CGRect(origin: .zero, size: size)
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

    var hasPendingSettle: Bool { settle != nil }

    /// Remove the view and free its Ghostty surface now (its screen, its
    /// scrollback), not whenever the view happens to be deallocated.
    func tearDown() {
        settle?.cancel()
        settle = nil
        if view.window?.firstResponder === view {
            view.window?.makeFirstResponder(nil)
        }
        view.removeFromSuperview()
        // Without a controller the view frees its surface and builds none.
        view.controller = nil
    }
}
