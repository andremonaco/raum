import AppKit
import GhosttyTerminal

/// The native grid: every pane of the active layout, its dividers, and the
/// Ghostty terminals of native-body tabs, in one view hierarchy above the
/// webview.
///
/// It owns no layout logic. Each snapshot (contract 1) says where everything
/// is; the grid converts layout units to points, diffs against what it shows,
/// and moves there — in one `NSAnimationContext` group when the snapshot
/// carries `animate`, so frame, header, tabs, border and terminal of every pane
/// move together. What the user does comes back as grid events (contract 3).
///
/// As a `CutoutView` it also lets web overlays (menus, dialogs, tooltips)
/// show through anywhere over the grid.
@MainActor
final class GridView: CutoutView {
    var panes: [String: GridPaneView] = [:]
    /// Panes that left the snapshot and are fading out.
    private var departing: [GridPaneView] = []
    var dividers: [String: GridDividerView] = [:]
    private var terminals: [String: GridTerminal] = [:]
    /// Native-body sessions the latest snapshot names, and their pane.
    private var wantedSessions: [String: String] = [:]
    /// Sessions the grid claimed in the registry (named by some snapshot).
    private var claimedSessions: Set<String> = []
    private(set) var snapshot: GridSnapshot?
    private var terminalAppearance: Appearance?
    /// One Ghostty app for every grid terminal, created with the first one.
    private var controllerStorage: TerminalController?
    private var controller: TerminalController {
        if let existing = controllerStorage { return existing }
        let created = TerminalController()
        created.setTerminalConfiguration((terminalAppearance ?? Appearance()).configuration())
        controllerStorage = created
        return created
    }
    var flightCounter = 0
    private var focusKey: FocusKey?
    let emit: (GridEvent) -> Void

    // Drag and drop (`GridView+Drag.swift`).
    var press: GridPress?
    var drag: GridDrag?
    var pendingDrop: PendingDrop?
    var anchorViews: [DropAnchorView] = []
    var tabGhost: TabGhostView?
    var slotCover: PassiveView?
    var dividersDimmed = false
    /// A drag was cancelled while the button was still down (Escape): its
    /// release is not a click.
    var swallowRelease = false
    // Drag previews (wave 3).
    /// The latest snapshot that is no drag preview: the real layout, which a
    /// drag hit-tests against and goes back to.
    var realSnapshot: GridSnapshot?
    /// Fires when the landing under a still pointer has dwelt long enough.
    var dwellTimer: DispatchWorkItem?
    /// Fires when a `drag-hover` got no preview in time.
    var hoverTimer: DispatchWorkItem?
    /// Repeats the `drag-hover` of a landing that stays engaged.
    var keepAliveTimer: DispatchWorkItem?
    /// Fires when a preview nobody wants was not taken back in time.
    var restoreTimer: DispatchWorkItem?
    /// The stand-in pane at a detached tab's landing.
    var landingView: GridPaneView?
    /// A previewing drag was cancelled: previews still in flight are stale.
    var ignoresPreviews = false
    /// The drag look the web was last told is on (`drag-active`), and for
    /// which drag.
    var announcedLook: (kind: GridEvent.DragKind, source: String, tab: String?)?

    private struct FocusKey: Equatable {
        var pane: String?
        var session: String?
    }

    init(emit: @escaping (GridEvent) -> Void) {
        self.emit = emit
        super.init(frame: .zero)
        autoresizesSubviews = false
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    // MARK: - Snapshot

    func apply(_ incoming: GridSnapshot) {
        guard let host = superview else { return }
        // A drag preview (contract 5) is drawn only while the drag in flight
        // asked for it; otherwise its panes keep their real geometry.
        let role = snapshotRole(incoming)
        let snap = role == .stalePreview ? withRealGeometry(incoming) : incoming
        if incoming.drag == nil {
            realSnapshot = incoming
            ignoresPreviews = false
            restoreTimer?.cancel()
            restoreTimer = nil
        }
        let previous = snapshot
        snapshot = snap
        let palette = GridPalette(snap.theme)
        // A dropped tab's strips take their final shape before the tabs are
        // re-laid out, so nothing jumps; the floating tab then flies in.
        if case let .tab(tab, false)? = pendingDrop?.kind { prepareTabLanding(snap, tab: tab) }
        // The dragged pane snaps into its landing slot of an accepted preview.
        let snapping = role == .preview ? draggedPaneId : nil
        let landedTab = landedTabPane(in: snap)
        // The snapshot answering a pane drop settles it: the mock card goes,
        // and the terminal is refitted once for where it ends up (below, by
        // the usual grow / shrink rule when it moves).
        let unmocked = droppedPaneToUnmock()

        // One appearance for every terminal (font size, colors).
        let look = snap.theme.terminal ?? Appearance()
        if look != terminalAppearance {
            terminalAppearance = look
            if let controller = controllerStorage {
                controller.setTerminalConfiguration(look.configuration())
                for terminal in terminals.values { terminal.view.fitToSize() }
            }
        }

        // The grid's own frame: `bounds`, CSS px from the content's top-left.
        let scale = window?.backingScaleFactor ?? 2
        let gridFrame = GridGeometry.snap(
            webFrame(in: host, x: snap.bounds.x, y: snap.bounds.y,
                     width: snap.bounds.width, height: snap.bounds.height),
            scale: scale
        )
        if frame != gridFrame { frame = gridFrame }
        isHidden = false
        let size = gridFrame.size

        let transition: GridAnimation? = if previous != nil, window != nil,
                                            let animate = snap.animate, animate.durationMs > 0
        {
            animate
        } else {
            nil
        }
        let animated = transition != nil
        let now = CACurrentMediaTime()

        let maximizedId = snap.effectiveMaximized
        let font = GridFonts.font(family: palette.chromeFontFamily, size: palette.chromeFontSize)
        let emptyFont = GridFonts.font(family: palette.chromeFontFamily, size: 12)

        // 1. Models and chrome of every pane in the snapshot.
        var seen = Set<String>()
        var targets: [String: CGRect] = [:]
        for model in snap.panes where !seen.contains(model.id) {
            seen.insert(model.id)
            let view = panes[model.id] ?? makePane(model)
            view.configure(
                model: model,
                chrome: paneChrome(model, snap),
                palette: palette,
                font: font,
                emptyFont: emptyFont
            )
            let topLeft = GridGeometry.snap(
                GridGeometry.paneFrame(
                    model.rect, gridSize: size, gap: snap.gap, maximized: maximizedId == model.id),
                scale: scale
            )
            targets[model.id] = GridGeometry.flip(topLeft, height: size.height)
        }
        for (id, view) in panes where !seen.contains(id) {
            panes[id] = nil
            view.shown = false
            departing.append(view)
        }

        // 2. Existing terminals follow their tab to its pane.
        let moved = rehostTerminals(snap)

        // 3. Geometry and visibility of every pane.
        var moving: [GridPaneView] = []
        var fadingIn: [GridPaneView] = []
        var fadingOut: [GridPaneView] = []
        var landings: [(pane: String, flight: Int)] = []
        for id in snap.panes.map(\.id) where targets[id] != nil {
            guard let view = panes[id], let model = snap.panes.first(where: { $0.id == id }),
                  let target = targets.removeValue(forKey: id)
            else { continue }
            let wasShown = view.shown && view.placed && !view.fadingOut
            let shown = snap.isShown(model)
            view.shown = shown

            if shown, draggedPaneId == id, snapping != id {
                // Lifted and following the pointer: only its slot changes.
                view.targetFrame = target
                view.layoutContents(size: view.frame.size, animated: false)
                continue
            }

            if !shown {
                // Keeps its frame (`targetFrame` stays what it was placed at);
                // it is placed anew when it appears again.
                if wasShown, animated {
                    startFade(view)
                    fadingOut.append(view)
                } else if !view.fadingOut {
                    view.isHidden = true
                    view.alphaValue = 0
                }
                continue
            }

            if !wasShown, !view.fadingOut {
                // Appears: lands in place, fitted, and fades in.
                cancelFrameAnimations(view)
                view.flight = nil
                place(view, target, animated: false)
                view.layoutContents(size: target.size, animated: false)
                view.targetFrame = target
                view.isHidden = false
                if let terminal = activeTerminal(of: view) {
                    terminal.fit(to: view.bodySize(for: target.size))
                }
                if animated, landedTab != id {
                    startFade(view)
                    fadingIn.append(view)
                } else {
                    // (A detached tab's pane takes its stand-in's place as is.)
                    view.layer?.removeAnimation(forKey: "opacity")
                    view.alphaValue = 1
                }
                continue
            }

            if view.fadingOut || view.alphaValue < 1 {
                // Was fading out (a quick maximize then restore): back in.
                startFade(view)
                if animated {
                    fadingIn.append(view)
                } else {
                    view.alphaValue = 1
                }
            }

            // The snapping pane moves even into the slot it came from: it is
            // under the pointer, or gliding back there.
            let snaps = snapping == id && (view.flight?.to ?? view.frame) != target
            guard target != view.targetFrame || snaps else {
                // Same place: only the contents may have changed (a new tab
                // is placed directly; unchanged children are left alone).
                view.layoutContents(size: target.size, animated: false)
                continue
            }

            // Moves: start from what is on screen, even mid-flight.
            let current = view.flight?.frame(at: now) ?? view.frame
            if view.flight != nil {
                cancelFrameAnimations(view)
                place(view, current, animated: false)
                view.layoutContents(size: current.size, animated: false)
            }
            view.targetFrame = target
            let terminal = fittableTerminal(of: view)
            if let transition {
                flightCounter += 1
                view.flight = PaneFlight(
                    id: flightCounter, from: current, to: target, start: now,
                    duration: transition.durationMs / 1000, curve: CubicBezier(transition.easing)
                )
                landings.append((view.paneId, flightCounter))
                // Refit once: before a grow (the frame reveals laid-out
                // content), after a shrink (the content is cropped meanwhile,
                // and `land` fits it).
                let from = view.bodySize(for: current.size)
                let to = view.bodySize(for: target.size)
                if let terminal, to.width >= from.width, to.height >= from.height,
                   terminal.view.frame.size != to
                {
                    terminal.fit(to: to)
                }
                moving.append(view)
            } else if snapping == id {
                // A preview without motion still snaps with the settle motion.
                glide(view, to: target)
            } else {
                view.flight = nil
                place(view, target, animated: false)
                view.layoutContents(size: target.size, animated: false)
                // Divider drags and window resizes: fit once it holds still.
                if let terminal, terminal.view.frame.size != view.bodySize(for: target.size) {
                    terminal.fitWhenSettled(to: view.bodyView)
                }
            }
        }

        // Departed panes fade out where they are, then go.
        for view in departing where !view.fadingOut {
            if animated, !view.isHidden {
                startFade(view)
                fadingOut.append(view)
            } else {
                view.removeFromSuperview()
            }
        }
        departing.removeAll { $0.superview == nil }

        // 4. Terminals for sessions that have none yet, now that bodies have
        // their size; and which bodies are native.
        createTerminals(moved: moved)

        // 5. Dividers, hidden while a pane is maximized.
        let dividerPlan = applyDividers(
            snap, size: size, scale: scale, animated: animated, palette: palette,
            showing: maximizedId == nil
        )

        // 6. Stacking: the maximized pane, or the one being restored, on top.
        let topId = maximizedId ?? (animated ? previous?.effectiveMaximized : nil)
        restack(order: snap.panes.map(\.id), top: topId)

        // 7. Run the motion.
        if let transition {
            let duration = transition.durationMs / 1000
            let easing = transition.easing.map { Float($0) }
            let fadedOut = fadingOut
            let dividersOut = dividerPlan.fadeOuts
            NSAnimationContext.runAnimationGroup({ context in
                context.duration = duration
                context.timingFunction = CAMediaTimingFunction(
                    controlPoints: easing[0], easing[1], easing[2], easing[3])
                for view in moving {
                    place(view, view.targetFrame, animated: true)
                    view.layoutContents(size: view.targetFrame.size, animated: true)
                }
                for view in fadingIn { view.animator().alphaValue = 1 }
                for view in fadingOut { view.animator().alphaValue = 0 }
                for (view, target) in dividerPlan.moves { place(view, target, animated: true) }
                for view in dividerPlan.fadeIns { view.animator().alphaValue = 1 }
                for view in dividerPlan.fadeOuts { view.animator().alphaValue = 0 }
            }, completionHandler: { [weak self] in
                MainActor.assumeIsolated {
                    self?.land(landings, fadedOut: fadedOut, dividersOut: dividersOut)
                }
            })
        }

        if drag != nil || pendingDrop != nil || dividersDimmed || landingView != nil { reconcileDrag(role) }
        // A settled pane that did not move is fitted now; a moving one when
        // it lands.
        if let unmocked, unmocked.flight == nil { settleTerminal(unmocked) }
        collectTerminals()
        refreshTerminalDisplay()
        updateFirstResponder(snap)
    }

    /// How `model` is drawn besides its own state.
    private func paneChrome(_ model: GridPane, _ snap: GridSnapshot) -> PaneChrome {
        let focusedId = snap.effectiveFocused
        return PaneChrome(
            focused: focusedId == model.id,
            anyFocused: focusedId != nil,
            maximized: snap.effectiveMaximized == model.id,
            dragActive: draggedPaneId != nil
        )
    }

    /// Re-draw every pane's chrome from the latest snapshot (a drag began or
    /// ended, which changes how headers look).
    func refreshChrome() {
        guard let snap = snapshot else { return }
        let palette = GridPalette(snap.theme)
        let font = GridFonts.font(family: palette.chromeFontFamily, size: palette.chromeFontSize)
        let emptyFont = GridFonts.font(family: palette.chromeFontFamily, size: 12)
        for model in snap.panes {
            panes[model.id]?.configure(
                model: model, chrome: paneChrome(model, snap), palette: palette, font: font, emptyFont: emptyFont)
        }
    }

    /// Prepare a fade from what is on screen (an interrupted fade continues).
    private func startFade(_ view: GridPaneView) {
        let current = CGFloat(view.layer?.presentation()?.opacity ?? Float(view.alphaValue))
        view.layer?.removeAnimation(forKey: "opacity")
        view.alphaValue = current
        view.isHidden = false
        view.fadingOut = !view.shown
    }

    /// The end of an animation group: fit terminals that shrank, hide what
    /// faded out, drop what left.
    private func land(
        _ landings: [(pane: String, flight: Int)],
        fadedOut: [GridPaneView],
        dividersOut: [GridDividerView]
    ) {
        for (id, flightId) in landings {
            // A newer snapshot may have re-planned this pane; then it is not
            // ours to land.
            guard let view = panes[id], view.flight?.id == flightId else { continue }
            view.flight = nil
            if let terminal = fittableTerminal(of: view), terminal.view.frame.size != view.bodyView.bounds.size {
                terminal.fit(to: view.bodyView.bounds.size)
            }
        }
        for view in fadedOut where view.fadingOut && !view.shown {
            view.fadingOut = false
            view.isHidden = true
            if panes[view.paneId] !== view {
                view.removeFromSuperview()
            }
        }
        departing.removeAll { $0.superview == nil }
        for view in dividersOut where !view.shown { view.isHidden = true }
        collectTerminals()
        refreshTerminalDisplay()
    }

    // MARK: - Panes

    private func makePane(_ model: GridPane) -> GridPaneView {
        let view = GridPaneView(model: model)
        let id = model.id
        view.isHidden = true
        view.alphaValue = 0
        view.headerView.actions = HeaderActions(
            selectTab: { [weak self] tab in self?.emit(.tabSelect(pane: id, tab: tab)) },
            closeTab: { [weak self] tab in self?.emit(.tabClose(pane: id, tab: tab)) },
            newTab: { [weak self] in self?.emit(.tabNew(pane: id)) },
            minimize: { [weak self] in self?.emit(.paneMinimize(pane: id)) },
            toggleMaximize: { [weak self] in self?.emit(.paneMaximizeToggle(pane: id)) },
            close: { [weak self] in self?.emit(.paneClose(pane: id)) },
            review: { [weak self, weak view] in
                self?.emit(.paneReview(pane: id, tab: view?.model.activeTab?.id))
            },
            contextMenu: { [weak self, weak view] tab, event in
                guard let self else { return }
                let point = self.windowCSSPoint(event)
                self.emit(.contextMenu(
                    pane: id, tab: tab ?? view?.model.activeTab?.id, x: point.x, y: point.y))
            },
            press: { [weak self] tab, event in
                guard let self else { return }
                self.pressBegan(pane: id, tab: tab, at: self.gridPoint(event))
            },
            drag: { [weak self] event in
                guard let self else { return }
                self.pressMoved(to: self.gridPoint(event))
            },
            release: { [weak self] event in
                guard let self else { return false }
                return self.pressEnded(at: self.gridPoint(event))
            },
            renameTab: { [weak self] tab, label in
                self?.emit(.tabRename(pane: id, tab: tab, label: label))
            },
            renameEnded: { [weak self, weak view] in
                self?.restoreKeyboard(to: view)
            }
        )
        addSubview(view)
        panes[id] = view
        return view
    }

    /// Order: a dragged pane's slot cover, panes as in the snapshot (a
    /// file-drop target above the rest), then dividers, then the top pane (a
    /// dragged one, else the maximized one), then a detached tab's landing
    /// stand-in, the anchors and the floating tab.
    private func restack(order: [String], top maximizedTop: String?) {
        let top = draggedPaneId ?? maximizedTop
        let raised = Set(snapshot?.panes.filter { $0.highlight == .fileDrop }.map(\.id) ?? [])
        var rank = 0
        for id in order where !raised.contains(id) {
            guard let view = panes[id], id != top else { continue }
            view.zRank = rank
            rank += 1
        }
        for id in order where raised.contains(id) {
            guard let view = panes[id], id != top else { continue }
            view.zRank = rank
            rank += 1
        }
        for view in departing {
            view.zRank = rank
            rank += 1
        }
        for id in dividers.keys.sorted() {
            dividers[id]?.zRank = rank
            rank += 1
        }
        if let top, let view = panes[top] {
            view.zRank = rank
            rank += 1
        }
        let floating: [GridBaseView] = [landingView].compactMap { $0 } + anchorViews + [tabGhost].compactMap { $0 }
        for view in floating {
            view.zRank = rank
            rank += 1
        }
        slotCover?.zRank = -2
        let ranks = subviews.map { ($0 as? GridBaseView)?.zRank ?? -1 }
        if ranks != ranks.sorted() {
            // Reorders in place: no view leaves the window, so no terminal
            // loses its surface or the keyboard.
            sortSubviews(compareGridRank, context: nil)
        }
    }

    /// Restack for the latest snapshot (a drag view came or went).
    func restackNow() {
        restack(order: snapshot?.panes.map(\.id) ?? [], top: snapshot?.effectiveMaximized)
    }

    // MARK: - Dividers

    private struct DividerPlan {
        var moves: [(GridDividerView, CGRect)] = []
        var fadeIns: [GridDividerView] = []
        var fadeOuts: [GridDividerView] = []
    }

    private func applyDividers(
        _ snap: GridSnapshot,
        size: CGSize,
        scale: CGFloat,
        animated: Bool,
        palette: GridPalette,
        showing: Bool
    ) -> DividerPlan {
        var plan = DividerPlan()
        var seen = Set<String>()
        for model in snap.dividers where !seen.contains(model.id) {
            seen.insert(model.id)
            let view = dividers[model.id] ?? makeDivider(model)
            view.configure(model: model, palette: palette)
            view.gridSize = size
            let target = GridGeometry.flip(
                GridGeometry.snap(GridGeometry.dividerFrame(model.rect, gridSize: size), scale: scale),
                height: size.height
            )
            let wasShown = view.shown && view.placed
            view.shown = showing
            defer { view.targetFrame = target }
            if !showing {
                if wasShown, animated {
                    plan.fadeOuts.append(view)
                } else {
                    view.isHidden = true
                }
                continue
            }
            if !wasShown {
                cancelFrameAnimations(view)
                place(view, target, animated: false)
                view.isHidden = false
                if animated {
                    view.alphaValue = CGFloat(view.layer?.presentation()?.opacity ?? 0)
                    plan.fadeIns.append(view)
                } else {
                    view.alphaValue = 1
                }
                continue
            }
            if target != view.targetFrame {
                if animated {
                    plan.moves.append((view, target))
                } else {
                    cancelFrameAnimations(view)
                    place(view, target, animated: false)
                }
            }
        }
        for (id, view) in dividers where !seen.contains(id) {
            view.removeFromSuperview()
            dividers[id] = nil
        }
        return plan
    }

    private func makeDivider(_ model: GridDivider) -> GridDividerView {
        let view = GridDividerView(model: model)
        view.isHidden = true
        view.onMove = { [weak self] divider, position in
            self?.emit(.dividerMove(path: divider.path, index: divider.index, position: position))
        }
        view.onReset = { [weak self] divider in
            self?.emit(.dividerReset(path: divider.path, index: divider.index))
        }
        addSubview(view)
        dividers[model.id] = view
        return view
    }

    // MARK: - Terminals

    /// Record which pane each native-body session belongs to, claim its
    /// session (so output buffers), and move existing terminals to their pane.
    /// Returns the sessions whose terminal changed pane.
    private func rehostTerminals(_ snap: GridSnapshot) -> Set<String> {
        var wanted: [String: String] = [:]
        for model in snap.panes {
            for tab in model.tabs where tab.nativeBody {
                if let session = tab.sessionId, wanted[session] == nil {
                    wanted[session] = model.id
                }
            }
        }
        wantedSessions = wanted
        var moved = Set<String>()
        for (session, paneId) in wanted {
            _ = gridSessions.claim(session)
            claimedSessions.insert(session)
            guard let terminal = terminals[session], let pane = panes[paneId] else { continue }
            if terminal.view.superview !== pane.bodyView {
                terminal.host(in: pane.bodyView)
                moved.insert(session)
            }
        }
        return moved
    }

    /// Create the terminal of every wanted session whose pane has been laid
    /// out (a terminal is never created at a made-up size: its first fit
    /// resizes the tmux window). Then mark which bodies are native.
    private func createTerminals(moved: Set<String>) {
        for (session, paneId) in wantedSessions {
            guard let pane = panes[paneId] else { continue }
            let body = pane.bodySize(for: pane.targetFrame.size)
            if let terminal = terminals[session] {
                if moved.contains(session), pane.flight == nil, terminal.isDisplayed {
                    terminal.fit(to: body)
                }
                continue
            }
            guard pane.placed, body.width >= 1, body.height >= 1,
                  let backing = gridSessions.claim(session)
            else { continue }
            let terminal = GridTerminal(
                sessionId: session, session: backing, controller: controller, size: body)
            terminals[session] = terminal
            terminal.host(in: pane.bodyView)
        }
        for view in panes.values {
            view.hasNativeBody = activeTerminal(of: view) != nil
        }
    }

    /// Destroy terminals whose session left the snapshot or stopped being a
    /// native body (a parked tab), unless their pane is still on screen
    /// fading out (then `land` collects them). The terminal's surface is
    /// freed and its session released: output still in flight for it is
    /// dropped until a snapshot names it again, and then a fresh terminal is
    /// created, whose first fit makes the backend repaint it.
    private func collectTerminals() {
        for (id, terminal) in terminals where wantedSessions[id] == nil {
            let pane = terminal.view.superview.flatMap(enclosingPane(of:))
            if let pane, pane.superview != nil, pane.fadingOut { continue }
            terminals.removeValue(forKey: id)?.tearDown()
            gridSessions.release(id)
            claimedSessions.remove(id)
        }
        // Named once, never shown, gone now: release its buffered output.
        for id in claimedSessions where wantedSessions[id] == nil && terminals[id] == nil {
            gridSessions.release(id)
            claimedSessions.remove(id)
        }
    }

    /// Sessions with a live terminal (inspection for tests).
    var terminalSessionIds: Set<String> { Set(terminals.keys) }

    /// The terminal of a session (inspection for tests).
    func terminal(for session: String) -> GridTerminal? { terminals[session] }

    func activeTerminal(of pane: GridPaneView) -> GridTerminal? {
        pane.nativeSessionId.flatMap { terminals[$0] }
    }

    /// The pane's terminal when it may be refitted: not while the pane shows
    /// its mock card (a drag), so the terminal keeps its size underneath.
    func fittableTerminal(of pane: GridPaneView) -> GridTerminal? {
        pane.mock ? nil : activeTerminal(of: pane)
    }

    /// Only the active tab's terminal of a pane on screen draws; one under a
    /// mock card is masked.
    func refreshTerminalDisplay() {
        for (id, terminal) in terminals {
            guard let pane = terminal.view.superview.flatMap(enclosingPane(of:)) else {
                terminal.setDisplayed(false)
                continue
            }
            let onScreen = (pane.shown || pane.fadingOut) && !pane.isHidden && pane.superview != nil
            let displayed = onScreen && pane.nativeSessionId == id
            let wasDisplayed = terminal.isDisplayed
            terminal.setDisplayed(displayed)
            terminal.setMasked(pane.mock)
            if displayed, !wasDisplayed, pane.flight == nil {
                // Whatever moved while it was hidden is final now.
                terminal.fit(to: pane.bodySize(for: pane.targetFrame.size))
            }
        }
    }

    /// Whether `view` is (inside) one of the grid's terminals.
    func ownsTerminal(containing view: NSView?) -> Bool {
        guard let view, view.isDescendant(of: self) else { return false }
        return terminals.values.contains { view.isDescendant(of: $0.view) }
    }

    // MARK: - Focus

    /// A focused native-body pane gets the keyboard; focus moving to a web
    /// pane hands it back to the webview. Only on change, so the grid never
    /// steals focus from a web input on an unrelated snapshot.
    private func updateFirstResponder(_ snap: GridSnapshot) {
        let focused = snap.effectiveFocused
        let session = focused.flatMap { panes[$0] }.flatMap { activeTerminal(of: $0)?.sessionId }
        let key = FocusKey(pane: focused, session: session)
        guard key != focusKey else { return }
        focusKey = key
        // A tab label being edited keeps the keyboard; it hands it back
        // itself when it closes.
        if isRenaming { return }
        if let session, let terminal = terminals[session], terminal.isDisplayed {
            window?.makeFirstResponder(terminal.view)
        } else if let responder = window?.firstResponder as? NSView, responder.isDescendant(of: self) {
            window?.makeFirstResponder(webView())
        }
    }

    func webView() -> NSView? {
        guard let content = window?.contentView else { return nil }
        func search(_ view: NSView, depth: Int) -> NSView? {
            if NSStringFromClass(type(of: view)).contains("WKWebView") { return view }
            guard depth > 0 else { return nil }
            for child in view.subviews where child !== self {
                if let found = search(child, depth: depth - 1) { return found }
            }
            return nil
        }
        return search(content, depth: 3) ?? content
    }

    // MARK: - Pointer

    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        // Empty grid space belongs to the webview underneath.
        return hit === self ? nil : hit
    }

    // A click no grid view handled travels up the responder chain to here.
    // It began on native chrome, so it must not continue into the webview
    // (the content view, or its parent) and land on whatever is under it.
    override func mouseDown(with _: NSEvent) {}
    override func mouseUp(with _: NSEvent) {}
    override func mouseDragged(with _: NSEvent) {}
    override func rightMouseDown(with _: NSEvent) {}
    override func rightMouseUp(with _: NSEvent) {}
    override func otherMouseDown(with _: NSEvent) {}
    override func otherMouseUp(with _: NSEvent) {}
    override func scrollWheel(with _: NSEvent) {}

    /// From the event monitor, before the click is dispatched. Nil: not the
    /// grid's. True: consumed (a double-click that maximizes).
    func handlePointerDown(_ event: NSEvent, hit: NSView?) -> Bool? {
        guard let hit, hit.isDescendant(of: self) else { return nil }
        // The rename field handles its own clicks (caret, selection).
        if isInRenameEditor(hit) { return false }
        guard let pane = enclosingPane(of: hit) else { return false }
        emit(.focus(pane: pane.paneId, tab: pane.model.activeTab?.id))
        let inHeader = hit.isDescendant(of: pane.headerView)
        let onControl = inHeader && isControl(hit)
        let inBody = hit.isDescendant(of: pane.bodyView)
        if event.type == .leftMouseDown, event.clickCount == 2, (inHeader && !onControl) || inBody {
            emit(.paneMaximizeToggle(pane: pane.paneId))
            return true
        }
        if inHeader {
            if let terminal = activeTerminal(of: pane), terminal.isDisplayed {
                window?.makeFirstResponder(terminal.view)
            } else if let responder = window?.firstResponder as? NSView,
                      responder.isDescendant(of: self)
            {
                window?.makeFirstResponder(webView())
            }
        }
        return false
    }

    private func isInRenameEditor(_ view: NSView) -> Bool {
        var current: NSView? = view
        while let candidate = current, candidate !== self {
            if candidate is RenameEditor { return true }
            current = candidate.superview
        }
        return false
    }

    private func isControl(_ view: NSView) -> Bool {
        var current: NSView? = view
        while let candidate = current, !(candidate is HeaderView) {
            if candidate is TabView || candidate is GlyphButton { return true }
            current = candidate.superview
        }
        return false
    }

    private func enclosingPane(of view: NSView) -> GridPaneView? {
        var current: NSView? = view
        while let candidate = current, candidate !== self {
            if let pane = candidate as? GridPaneView { return pane }
            current = candidate.superview
        }
        return nil
    }

    /// An event's location in window CSS px (top-left of the content).
    private func windowCSSPoint(_ event: NSEvent) -> CGPoint {
        guard let content = window?.contentView else { return .zero }
        let point = content.convert(event.locationInWindow, from: nil)
        return CGPoint(x: point.x, y: content.isFlipped ? point.y : content.bounds.height - point.y)
    }

    // MARK: - Inspection

    /// The view of a pane in the latest snapshot.
    func paneView(_ id: String) -> GridPaneView? { panes[id] }

    /// The view of a divider in the latest snapshot.
    func dividerView(_ id: String) -> GridDividerView? { dividers[id] }

    // MARK: - Teardown

    func tearDown() {
        press = nil
        drag = nil
        pendingDrop?.fallback.cancel()
        pendingDrop = nil
        for timer in [dwellTimer, hoverTimer, keepAliveTimer, restoreTimer] { timer?.cancel() }
        dwellTimer = nil
        hoverTimer = nil
        keepAliveTimer = nil
        restoreTimer = nil
        landingView?.removeFromSuperview()
        landingView = nil
        for (id, terminal) in terminals {
            terminal.tearDown()
            gridSessions.remove(id)
        }
        terminals.removeAll()
        removeFromSuperview()
    }
}

/// `sortSubviews` comparator: grid children by `zRank`.
private func compareGridRank(_ a: NSView, _ b: NSView, _: UnsafeMutableRawPointer?) -> ComparisonResult {
    MainActor.assumeIsolated {
        let left = (a as? GridBaseView)?.zRank ?? -1
        let right = (b as? GridBaseView)?.zRank ?? -1
        if left < right { return .orderedAscending }
        if left > right { return .orderedDescending }
        return .orderedSame
    }
}
