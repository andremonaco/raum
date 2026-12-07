import AppKit
import GhosttyTerminal

// Contract 7 on the grid: search and actions by session, the terminals'
// events (scroll state, file drops, the body's context menu), and the keys
// rewritten by pane kind.
extension GridView {
    // MARK: Wiring

    /// Route a new terminal's events to the grid's, by its session (it can
    /// move between panes).
    func wire(_ terminal: GridTerminal) {
        let session = terminal.sessionId
        terminal.onScrollChange = { [weak self] up in
            guard let self else { return }
            if let pane = paneView(forSession: session), pane.nativeSessionId == session {
                refreshScrollToBottom(in: pane)
            }
            emit(.scrollState(sessionId: session, scrolledUp: up))
        }
        terminal.view.onContextMenu = { [weak self] event in
            self?.terminalContextMenu(session: session, event: event)
        }
        terminal.onViewport = { [weak self] viewport in
            gridSessions.noteViewport(session, viewport)
            self?.viewportMoved(session: session)
        }
        terminal.onHistoryRequest = { [weak self] rows, maxRows in
            self?.emit(.historyRequest(sessionId: session, rows: rows, maxRows: maxRows))
        }
        terminal.onHistoryRelease = { [weak self] in
            self?.emit(.historyRelease(sessionId: session))
        }
        terminal.onSurfaceSettled = { [weak self] in self?.surfaceSettled(session: session) }
        terminal.onSurfaceSized = { [weak self] size in self?.firstSizeKnown(session: session, size: size) }
        terminal.onSurfaceFailed = { [weak self] failure in
            self?.emit(.terminalSurface(sessionId: session, failure: failure))
        }
        terminal.onSurfaceRecovered = { [weak self] in
            self?.emit(.terminalSurface(sessionId: session, failure: nil))
        }
        terminal.onSearchUpdate = { [weak self] state in
            self?.emit(.searchResult(sessionId: session, query: state.query, total: state.total, index: state.index))
        }
    }

    // MARK: Seeds (contract 8)

    /// `raum_grid_seed_begin` reached the main thread.
    func seedBegan(session: String, generation: UInt64) {
        terminals[session]?.seedBegan(generation)
    }

    /// Ghostty has parsed a seed: its terminal puts the viewport back, then
    /// the registry lets the held bytes through. A session without a
    /// terminal (not created yet, or gone) has no viewport to keep.
    func seedParsed(session: String, generation: UInt64, record: SeedRecord?) {
        guard gridSessions.seedIsCurrent(session, generation: generation, phase: .settling) else { return }
        let finish = { gridSessions.settleSeed(session, generation: generation) }
        guard let terminal = terminals[session] else {
            finish()
            return
        }
        terminal.restoreAfterSeed(generation, record: record, finish: finish)
    }

    /// A seed window was given up (a watchdog).
    func seedAbandoned(session: String, generation: UInt64) {
        terminals[session]?.seedAbandoned(generation)
    }

    /// A seed needs a surface with `limit` of scrollback: build it, then let
    /// the queued seed through. Without a terminal there is nothing to build.
    func prepareSurface(session: String, limit: Int) {
        guard let terminal = terminals[session] else {
            _ = gridSessions.unmuteResize(session)
            SeedFlow.replay(session)
            return
        }
        terminal.prepareSurface(limit: limit, controller: surfaceController(forLimit: limit)) {
            SeedFlow.replay(session)
        }
        // The session's output goes to the surface being built: a seed that
        // begins before the swap compares its tier with that one.
        if terminal.pendingLimit == limit { gridSessions.noteLimit(session, limit) }
    }

    /// A new terminal's surface has its real size: its held report goes out
    /// if it is that size, else the matching one will when it comes; after
    /// `firstSizeWait` the latest held one goes out regardless.
    func firstSizeKnown(session: String, size: GridSize) {
        if let held = gridSessions.expectFirstSize(session, size) {
            emit(.resize(sessionId: session, cols: held.columns, rows: held.rows))
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + GridView.firstSizeWait) { [weak self] in
            MainActor.assumeIsolated {
                guard let self, let held = gridSessions.endFirstSizeWait(session) else { return }
                self.emit(.resize(sessionId: session, cols: held.columns, rows: held.rows))
            }
        }
    }

    /// How long a new terminal's size reports may wait for its real size.
    static let firstSizeWait: TimeInterval = 0.5

    /// Ghostty builds no surface while the displays sleep (contract 9):
    /// when they wake, or the screens change, refused terminals try again
    /// at once instead of at their next backoff.
    func observeDisplayWake() {
        NSWorkspace.shared.notificationCenter.addObserver(
            self, selector: #selector(displaysWoke), name: NSWorkspace.screensDidWakeNotification, object: nil)
        NotificationCenter.default.addObserver(
            self, selector: #selector(displaysWoke), name: NSApplication.didChangeScreenParametersNotification,
            object: nil)
    }

    @objc func displaysWoke() {
        for terminal in terminals.values { terminal.displaysWoke() }
    }

    /// A resize report held back while a terminal swaps surfaces.
    func heldResize(session: String, columns: Int, rows: Int) {
        terminals[session]?.pendingResized(GridSize(columns: columns, rows: rows))
    }

    /// A terminal swapped surfaces (or gave a new one up): the registry
    /// learns its limit, resize reports go through again — with the size it
    /// ended at, when that is not the one tmux has — and unused apps go.
    private func surfaceSettled(session: String) {
        guard let terminal = terminals[session] else { return }
        gridSessions.noteLimit(session, terminal.limit)
        if let size = gridSessions.unmuteResize(session) {
            emit(.resize(sessionId: session, cols: size.columns, rows: size.rows))
        }
        pruneControllers()
    }

    /// The pane a session's terminal is in, per the latest snapshot.
    func paneView(forSession session: String) -> GridPaneView? {
        wantedSessions[session].flatMap { paneView($0) }
    }

    /// What the pane of a session runs.
    func kind(ofSession session: String) -> TerminalKind {
        TerminalKind(paneView(forSession: session)?.model.kind ?? "")
    }

    /// The tab of `pane` that shows `session`, else its active tab.
    private func tab(of pane: GridPaneView, session: String) -> String? {
        pane.model.tabs.first { $0.sessionId == session }?.id ?? pane.model.activeTab?.id
    }

    func refreshScrollToBottom(in pane: GridPaneView) {
        let terminal = activeTerminal(of: pane)
        pane.scrollToBottomButton.isHidden =
            pane.mock || terminal?.isDisplayed != true || terminal?.scroll.scrolledUp != true
    }

    // MARK: Search (`raum_grid_search`)

    /// Search a session's terminal and report the result, naming the query
    /// it answers (nil is ""). A session without a terminal reports no
    /// matches, so the find bar is never left waiting.
    func search(session: String, query: String?, direction: Int32) {
        let asked = query ?? ""
        guard let terminal = terminals[session] else {
            emit(.searchResult(sessionId: session, query: asked, total: 0, index: -1))
            return
        }
        let state = terminal.runSearch(query, step: SearchStep(direction: direction))
        gridSessions.watchOutput(session, state != nil)
        emit(.searchResult(sessionId: session, query: asked, total: state?.total ?? 0, index: state?.index ?? -1))
        updateSearchRefresh()
        // Output parsed between the count above and `watchOutput` left no
        // mark: count once more on the next tick regardless.
        if state != nil { searchRecheck.insert(session) }
    }

    /// While a search is open, recount its matches when output arrived and
    /// report a change. Output is still being parsed when it is noted, so a
    /// terminal is counted once more on the tick after.
    private func updateSearchRefresh() {
        let searching = terminals.values.contains { $0.search != nil }
        if !searching {
            searchRefresh?.cancel()
            searchRefresh = nil
            return
        }
        guard searchRefresh == nil else { return }
        let timer = DispatchSource.makeTimerSource(queue: .main)
        timer.schedule(deadline: .now() + GridView.searchRefreshInterval, repeating: GridView.searchRefreshInterval)
        searchRecheck = []
        timer.setEventHandler { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                var next: Set<String> = []
                // A terminal being seeded is counted once its seed settled
                // (`restoreAfterSeed` sets the count itself: new matches from
                // a seed are older ones, not newer).
                for (session, terminal) in self.terminals where terminal.search != nil && !terminal.isSeeding {
                    // A count of a deep terminal is expensive: it waits its
                    // turn (its output mark stays for then).
                    guard terminal.mayRecount() else { continue }
                    let fresh = gridSessions.takeOutputMark(session)
                    guard fresh || self.searchRecheck.contains(session) else { continue }
                    if fresh { next.insert(session) }
                    if let state = terminal.recountSearch() {
                        self.emit(.searchResult(
                            sessionId: session, query: state.query, total: state.total, index: state.index
                        ))
                    }
                }
                self.searchRecheck = next
                if !self.terminals.values.contains(where: { $0.search != nil }) {
                    self.searchRefresh?.cancel()
                    self.searchRefresh = nil
                }
            }
        }
        searchRefresh = timer
        timer.resume()
    }

    /// How often an open search looks for new output.
    static let searchRefreshInterval: DispatchTimeInterval = .milliseconds(400)

    // MARK: Actions (`raum_grid_perform`)

    /// The six terminal actions of contract 7, `rename` (the web tab
    /// menu's Rename…), `reference-copied` (the link button's copied tip),
    /// plus the keyboard hand-off for web UI drawn over a native terminal
    /// (the find bar, the body menu): `blur` gives the webview the keyboard and keeps it there until
    /// `focus` or a press in a pane (`KeyboardHandoff`); `focus` gives it
    /// back to the session's terminal if its pane is still the focused one,
    /// the terminal is shown and the window is key, and otherwise does
    /// nothing.
    func perform(session: String, action name: String) {
        switch name {
        case "focus":
            guard !isRenaming, let terminal = terminals[session], let pane = paneView(forSession: session)
            else { return }
            let paneIsFocused = snapshot?.effectiveFocused == pane.paneId && pane.nativeSessionId == session
            guard keyboard.focus(
                paneIsFocused: paneIsFocused, displayed: terminal.isDisplayed,
                windowIsKey: window?.isKeyWindow ?? false
            ) else { return }
            window?.makeFirstResponder(terminal.view)
            return
        case "blur":
            // Only a grid terminal that has the keyboard gives it up.
            guard let responder = window?.firstResponder as? NSView, responder.isDescendant(of: self),
                  let holder = terminals.values.first(where: { responder.isDescendant(of: $0.view) })
            else { return }
            keyboard.blur(pane: paneView(forSession: holder.sessionId)?.paneId, session: holder.sessionId)
            window?.makeFirstResponder(webView())
            return
        case "rename":
            // The web tab menu's Rename…: the tab showing the session edits
            // its label in place, as a double-click on it does. The field
            // takes the keyboard, so a `blur` hand-off ends here.
            guard !isRenaming, let pane = paneView(forSession: session), !pane.model.spotlight,
                  let tab = pane.model.tabs.first(where: { $0.sessionId == session }), tab.renamable,
                  let view = pane.headerView.tabView(tab.id)
            else { return }
            keyboard.pointerDown()
            view.beginRename()
            return
        case "reference-copied":
            // The web copied the session's reference: a tip flashes under
            // the link button of a pane showing it (no toast).
            for pane in panes.values where pane.model.activeTab?.sessionId == session {
                pane.headerView.showReferenceCopied(session: session)
            }
            return
        default:
            break
        }
        guard let terminal = terminals[session], let action = TerminalAction(rawValue: name) else { return }
        terminal.perform(action, kind: kind(ofSession: session))
        // `clear` empties the terminal without output: count an open search
        // again on the next tick.
        if action == .clear, terminal.search != nil { searchRecheck.insert(session) }
    }

    // MARK: Keys

    /// Whether one of the grid's terminals has the keyboard.
    var gridTerminalIsFirstResponder: Bool {
        guard let responder = window?.firstResponder as? NSView, responder.isDescendant(of: self) else {
            return false
        }
        return terminals.values.contains { responder.isDescendant(of: $0.view) }
    }

    /// While web UI holds the keyboard (`blur`), a key that still finds a
    /// grid terminal first responder goes to the webview instead: it becomes
    /// first responder before the key is dispatched. True when it did.
    func handKeyToWebIfBlurred(_ event: NSEvent) -> Bool {
        guard event.type == .keyDown, keyboard.blurred else { return false }
        let onTerminal = gridTerminalIsFirstResponder
        guard onTerminal, !keyboard.keyGoesToTerminal(responderIsGridTerminal: onTerminal) else { return false }
        window?.makeFirstResponder(webView())
        return true
    }

    /// A key press for one of the grid's terminals that its pane's kind
    /// rewrites (Shift+Enter, Cmd+V with an image): sent as bytes, and true.
    /// Everything else — and anything while an input method composes — is
    /// left to Ghostty and the app shortcuts.
    func handleTerminalKey(_ event: NSEvent) -> Bool {
        guard event.type == .keyDown, let responder = window?.firstResponder as? NSView,
              responder.isDescendant(of: self),
              let terminal = terminals.values.first(where: { responder.isDescendant(of: $0.view) }),
              !terminal.view.hasMarkedText()
        else { return false }
        let flags = event.modifierFlags
        let chord = KeyChord(
            keyCode: event.keyCode,
            character: event.charactersIgnoringModifiers?.lowercased() ?? "",
            shift: flags.contains(.shift),
            control: flags.contains(.control),
            option: flags.contains(.option),
            command: flags.contains(.command)
        )
        guard let bytes = TerminalKeys.rewrite(
            chord, kind: kind(ofSession: terminal.sessionId), clipboard: { Clipboard.content() }
        ) else { return false }
        terminal.type(bytes)
        return true
    }

    // MARK: Pointer

    /// A right click on a native body: the web shows the body's menu.
    private func terminalContextMenu(session: String, event: NSEvent) {
        guard let terminal = terminals[session], let pane = paneView(forSession: session) else { return }
        let local = terminal.view.convert(event.locationInWindow, from: nil)
        let topLeft = CGPoint(
            x: local.x, y: terminal.view.isFlipped ? local.y : terminal.view.bounds.height - local.y)
        let point = windowCSSPoint(event)
        emit(.contextMenu(
            pane: pane.paneId, tab: tab(of: pane, session: session), x: point.x, y: point.y,
            area: .body(hasSelection: terminal.hasSelection, link: terminal.link(at: topLeft))
        ))
    }
}
