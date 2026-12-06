import AppKit

// Contract 10 on the grid: the run buttons of the commands an agent
// suggested, after where each shows in its terminal (`SuggestedCommands.swift`).
// A pane looks again when its terminal scrolls, when a snapshot or a drag
// changed what is drawn, and on a short timer while it has commands: a
// harness redraws its screen without scrolling.
extension GridView {
    /// How often panes with suggested commands look at their terminal again.
    static let commandScanInterval: DispatchTimeInterval = .milliseconds(300)

    /// Place the run buttons of every pane.
    func refreshCommandButtons() {
        for pane in panes.values { refreshCommandButtons(in: pane) }
        updateCommandScan()
    }

    /// Place the run buttons of the pane's active tab where its commands
    /// show; none while the pane is not drawn, is a mock card or a spotlight
    /// pane, or its terminal is not on screen yet.
    func refreshCommandButtons(in pane: GridPaneView) {
        guard let tab = pane.model.activeTab, !tab.commands.isEmpty,
              pane.shown, !pane.mock, !pane.model.spotlight,
              let terminal = activeTerminal(of: pane), terminal.isDisplayed, !terminal.isSeeding,
              let screen = terminal.viewportText()
        else {
            pane.commandOverlay.clear()
            return
        }
        let hits = CommandLocator.locate(tab.commands, rows: screen.rows)
        pane.commandOverlay.show(hits, commands: tab.commands, cell: screen.cell, palette: pane.palette)
    }

    /// A terminal's viewport moved: its pane looks again once this turn of
    /// the run loop is done (a scroll reports many times a frame).
    func viewportMoved(session: String) {
        guard let pane = paneView(forSession: session), pane.nativeSessionId == session,
              pane.model.activeTab?.commands.isEmpty == false
        else { return }
        let first = commandRescans.isEmpty
        commandRescans.insert(pane.paneId)
        guard first else { return }
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self else { return }
                let ids = self.commandRescans
                self.commandRescans = []
                for id in ids {
                    if let pane = self.panes[id] { self.refreshCommandButtons(in: pane) }
                }
            }
        }
    }

    /// Run the timer while some drawn pane has commands, and only then.
    private func updateCommandScan() {
        let wanted = panes.values.contains { $0.shown && $0.model.activeTab?.commands.isEmpty == false }
        guard wanted else {
            commandScan?.cancel()
            commandScan = nil
            return
        }
        guard commandScan == nil else { return }
        let timer = DispatchSource.makeTimerSource(queue: .main)
        timer.schedule(deadline: .now() + GridView.commandScanInterval, repeating: GridView.commandScanInterval)
        timer.setEventHandler { [weak self] in
            MainActor.assumeIsolated { self?.refreshCommandButtons() }
        }
        commandScan = timer
        timer.resume()
    }
}
