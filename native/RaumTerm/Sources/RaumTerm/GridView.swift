import AppKit
import GhosttyTerminal
import WebKit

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
    struct DividerEdgeKey: Hashable {
        let divider: String
        let pane: String
    }

    var dividers: [DividerEdgeKey: GridDividerView] = [:]
    /// The terminals by session (`GridView+Terminal.swift` reads them too).
    private(set) var terminals: [String: GridTerminal] = [:]
    /// Native-body sessions the latest snapshot names, and their pane.
    private(set) var wantedSessions: [String: String] = [:]
    /// Sessions the grid claimed in the registry (named by some snapshot).
    private var claimedSessions: Set<String> = []
    private(set) var snapshot: GridSnapshot?
    private var terminalAppearance: Appearance?
    /// One Ghostty app for every grid terminal, created with the first one.
    private var controllerStorage: TerminalController?
    private var controller: TerminalController {
        if let existing = controllerStorage { return existing }
        let created = (terminalAppearance ?? Appearance()).makeController()
        controllerStorage = created
        return created
    }

    /// Ghostty apps for terminals whose surface needs a larger scrollback
    /// limit, by limit (contract 8). Made when a seed first needs one,
    /// dropped when no terminal uses it any more.
    private var deepControllers: [Int: TerminalController] = [:]

    /// The Ghostty app whose surfaces get `limit` of scrollback.
    func controller(forLimit limit: Int) -> TerminalController {
        if limit == TerminalScrollback.limitBytes { return controller }
        if let existing = deepControllers[limit] { return existing }
        let created = (terminalAppearance ?? Appearance()).makeController(scrollbackLimit: limit)
        deepControllers[limit] = created
        return created
    }

    /// Tests: whether Ghostty may be asked for a surface now. False hands a
    /// terminal no app, so none is built: what a surface Ghostty refuses
    /// looks like from here (contract 9). Nil (always) in the app.
    var surfaceGate: (() -> Bool)?

    /// The app a terminal builds its surface with, unless the gate says no.
    func surfaceController(forLimit limit: Int) -> TerminalController? {
        surfaceGate?() == false ? nil : controller(forLimit: limit)
    }

    /// Drop the deep apps no terminal uses.
    func pruneControllers() {
        let used = Set(terminals.values.flatMap { [$0.limit, $0.pendingLimit].compactMap { $0 } })
        deepControllers = deepControllers.filter { used.contains($0.key) }
    }

    /// The scrollback limits deep apps exist for (inspection for tests).
    var deepControllerLimits: Set<Int> { Set(deepControllers.keys) }

    /// The Ghostty configuration every grid terminal runs with, nil before
    /// the first terminal (inspection for tests).
    var terminalConfigText: String? { controllerStorage?.renderedConfig }

    /// How often a changed `theme.terminal` was pushed to the open terminals
    /// (inspection for tests).
    private(set) var terminalAppearanceUpdates = 0
    private var focusKey: FocusKey?
    let emit: (GridEvent) -> Void

    /// Emit what a pane's chrome asked for, unless the pane is a spotlight
    /// pane, whose chrome is read-only (contract 9).
    func emitChrome(_ event: GridEvent, pane id: String) {
        guard panes[id]?.model.spotlight != true else { return }
        emit(event)
    }

    /// Fits a pane's terminal once its motion lands, by pane id.
    private var landingTimers: [String: DispatchWorkItem] = [:]
    /// The pane flying to or from the whole grid (maximize, restore) until
    /// it lands: on top, with the maximize lift.
    private var zoomingPaneId: String?
    /// The dividers stay hidden until a restore has landed.
    private var dividersHeld = false
    /// The pane whose header the pointer is over (the review-link hover).
    var hoveredPaneId: String? {
        didSet {
            guard hoveredPaneId != oldValue else { return }
            // Only a review-linked pane's hover changes how headers look.
            let linked = Set(snapshot?.panes.filter { $0.highlight == .reviewLink }.map(\.id) ?? [])
            if [hoveredPaneId, oldValue].contains(where: { $0.map(linked.contains) ?? false }) { refreshChrome() }
        }
    }

    // Drag and drop (`GridView+Drag.swift`).
    var press: GridPress?
    var drag: GridDrag?
    var pendingDrop: PendingDrop?
    var tabGhost: TabGhostView?
    var slotCover: PassiveView?
    var dividersDimmed = false
    private var pointerTracking: NSTrackingArea?
    /// The pointer shows a handle's cursor, which the grid has to take back.
    private(set) var showsResizeCursor = false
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
    /// Recounts the matches of open searches while output arrives
    /// (`GridView+Terminal.swift`).
    var searchRefresh: DispatchSourceTimer?
    /// Looks for suggested commands again while some pane has them
    /// (`GridView+Commands.swift`).
    var commandScan: DispatchSourceTimer?
    /// Panes whose terminal scrolled, to look at once this turn of the run
    /// loop is done.
    var commandRescans: Set<String> = []
    /// The web took the keyboard over a native terminal (`blur`).
    var keyboard = KeyboardHandoff()
    /// Searched sessions that received output just before the last tick.
    var searchRecheck: Set<String> = []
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
        // Every file drag over the grid is the grid's (`GridView+FileDrop`).
        registerForDraggedTypes(GridView.fileDragTypes)
        observeDisplayWake()
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    /// The pane motion of the latest snapshot's theme (`--pane-ease` etc.).
    var paneMotion: PaneMotion {
        snapshot.map { GridPalette($0.theme).motion } ?? .standard
    }

    /// Web overlays open and close on the web's clock (`--overlay-fade`).
    override var overlayFade: MotionTiming { paneMotion.overlay }

    /// The panes' sheets: all of a pane whose body is native (or the mock
    /// card), only the header of one whose body is web. The canvas between
    /// the panes and a web body are the web's, which dims them itself.
    override var paintedRegion: CGPath? {
        let palette = snapshot.map { GridPalette($0.theme) }
        let radius = CGFloat(palette?.radius ?? 12)
        let path = CGMutablePath()
        for view in panes.values where !view.isHidden {
            // Where the pane ends up (the grid is not flipped, a pane is).
            let frame = view.frame
            if view.hasNativeBody || view.mock {
                let corner = min(radius, frame.width / 2, frame.height / 2)
                path.addRoundedRect(in: frame, cornerWidth: corner, cornerHeight: corner)
            } else {
                let header = GridGeometry.headerRect(
                    frameSize: frame.size, headerHeight: palette?.headerHeight ?? 33)
                path.addRect(CGRect(
                    x: frame.minX + header.minX, y: frame.maxY - header.maxY,
                    width: header.width, height: header.height
                ))
            }
        }
        return path
    }

    // MARK: - Snapshot

    func apply(_ incoming: GridSnapshot) {
        guard let host = superview else { return }
        // A drag preview (contract 5) is drawn only while the drag in flight
        // asked for it; otherwise its panes keep their real geometry.
        let role = snapshotRole(incoming)
        var snap = role == .stalePreview ? withRealGeometry(incoming) : incoming
        if role == .layout {
            // A preview that answers a committed release is the layout the
            // drop makes (contract 5): the real layout from now on, which
            // the next drag hit-tests against and goes back to.
            snap.drag = nil
            realSnapshot = snap
            ignoresPreviews = false
            restoreTimer?.cancel()
            restoreTimer = nil
        }
        let previous = snapshot
        snapshot = snap
        let palette = GridPalette(snap.theme)
        let motion = palette.motion
        // A dropped tab's strips take their final shape before the tabs are
        // re-laid out, so nothing jumps; the floating tab then flies in.
        if case let .tab(tab, false)? = pendingDrop?.kind { prepareTabLanding(snap, tab: tab) }
        // The dragged pane snaps into its landing slot of an accepted preview.
        let snapping = role == .preview ? draggedPaneId : nil
        let landedTab = landedTabPane(in: snap)
        // The snapshot answering a pane drop settles it: the mock card goes,
        // and the terminal is refitted once for where it ends up (below, by
        // `movePane` when it moves).
        let unmocked = droppedPaneToUnmock()

        // One appearance for every terminal (font size, colors). A change
        // reaches the terminals already open: the controller pushes the new
        // configuration to every surface it made.
        let look = snap.theme.terminal ?? Appearance()
        if look != terminalAppearance {
            terminalAppearance = look
            if let controller = controllerStorage {
                controller.setTerminalConfiguration(look.configuration())
                for (limit, deep) in deepControllers {
                    deep.setTerminalConfiguration(look.configuration(scrollbackLimit: limit))
                }
                for terminal in terminals.values { terminal.view.fitToSize() }
                terminalAppearanceUpdates += 1
            }
        }

        // The grid's own frame: `bounds`, CSS px from the content's top-left.
        // (Qualified: WebKit, imported for `WebCover`, gives NSView a
        // `webFrame` of its own.)
        let scale = window?.backingScaleFactor ?? 2
        let gridFrame = GridGeometry.snap(
            RaumTerm.webFrame(in: host, x: snap.bounds.x, y: snap.bounds.y,
                              width: snap.bounds.width, height: snap.bounds.height),
            scale: scale
        )
        if frame != gridFrame { frame = gridFrame }
        isHidden = false
        let size = gridFrame.size

        let timing: MotionTiming? = if previous != nil, window != nil, let animate = snap.animate,
                                       animate.durationMs > 0
        {
            MotionTiming(animate)
        } else {
            nil
        }
        let animated = timing != nil
        let now = CACurrentMediaTime()

        // Maximize and restore: the target flies (lifted, on top) while the
        // panes it covers recede.
        let maximizedId = snap.effectiveMaximized
        let previousMaximized = previous?.effectiveMaximized
        let maximizing = animated && maximizedId != nil && maximizedId != previousMaximized
        let restoring = animated && maximizedId == nil && previousMaximized != nil
        if maximizing || restoring {
            let flying = maximizing ? maximizedId : previousMaximized
            // A pane still flying from the last maximize or restore (a
            // restore of A, then B maximized before A landed) lands without
            // the lift: only the pane in flight now wears it.
            if let previous = zoomingPaneId, previous != flying {
                panes[previous]?.setZooming(false, animated: true)
            }
            zoomingPaneId = flying
            dividersHeld = true
        } else if !animated, maximizedId == nil {
            dividersHeld = false
        }
        // A preview's snap moves on the preview's motion, also when the
        // snapshot carries none.
        let snapTiming = snap.animate.map(MotionTiming.init) ?? motion.dragTiming

        let font = GridFonts.font(family: palette.chromeFontFamily, size: palette.chromeFontSize)

        // 1. Models and chrome of every pane in the snapshot.
        var seen = Set<String>()
        var targets: [String: CGRect] = [:]
        for model in snap.panes where !seen.contains(model.id) {
            seen.insert(model.id)
            let view = panes[model.id] ?? makePane(model)
            view.configure(model: model, chrome: paneChrome(model, snap), palette: palette, font: font)
            let topLeft = GridGeometry.snap(
                GridGeometry.paneFrame(
                    model.rect, gridSize: size, gap: snap.gap, maximized: maximizedId == model.id),
                scale: scale
            )
            targets[model.id] = GridGeometry.flip(topLeft, height: size.height)
        }
        for (id, view) in panes where !seen.contains(id) {
            panes[id] = nil
            landingTimers.removeValue(forKey: id)?.cancel()
            view.shown = false
            departing.append(view)
        }

        // 2. Existing terminals follow their tab to its pane.
        let moved = rehostTerminals(snap)

        // 3. Geometry and visibility of every pane.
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
                view.layoutContents(size: view.frame.size)
                continue
            }

            if !shown {
                // Keeps its frame (`targetFrame` stays what it was placed at);
                // it is placed anew when it appears again. Covered by a pane
                // flying over it, it sinks and fades; otherwise it goes at
                // once, as on the web.
                if wasShown, maximizing {
                    view.setReceded(true, timing: motion.zoomTiming)
                    fadeOut(view, timing: motion.siblingsOut)
                } else if !view.fadingOut {
                    // (A sibling still fading under a maximize finishes it.)
                    view.isHidden = true
                    fade(view, to: 0, duration: 0)
                }
                continue
            }

            if !wasShown, !view.fadingOut {
                // Appears: lands in place, fitted, and comes in.
                landingTimers.removeValue(forKey: id)?.cancel()
                view.move(to: target, timing: nil)
                view.targetFrame = target
                view.isHidden = false
                if let terminal = activeTerminal(of: view) {
                    terminal.fit(to: view.bodySize(for: target.size))
                }
                let entrance = PaneEntrance.classify(
                    canAnimate: window != nil && landedTab != id, animated: animated,
                    entering: model.entering, restoring: restoring
                )
                appear(view, entrance, motion: motion)
                continue
            }

            if view.fadingOut || view.alphaValue < 1 {
                // Was going (a quick maximize then restore): back in.
                view.fadingOut = false
                appear(view, restoring ? .recede : .instant, motion: motion)
            }

            // The snapping pane moves even into the slot it came from: it is
            // under the pointer, or settling back there.
            let snaps = snapping == id && view.frame != target
            guard target != view.targetFrame || snaps else {
                // Same place: only the contents may have changed (a new tab
                // is placed directly; unchanged children are left alone).
                view.layoutContents(size: view.frame.size)
                continue
            }
            view.targetFrame = target
            if zoomingPaneId == id, maximizing || restoring {
                view.setZooming(true, animated: true)
            }
            // The snapped look goes on before the move, so its shadows and
            // rings ride the card's motion into the slot.
            if snapping == id { putOnSnapLook(view) }
            movePane(view, to: target, timing: snapping == id ? snapTiming : timing, now: now)
            if snapping == id { view.settleDragScale(timing: snapTiming) }
        }

        // A maximize or restore whose pane did not move has nothing to wait
        // for.
        if let id = zoomingPaneId {
            if let view = panes[id] {
                if !view.isMoving(at: now) { paneLanded(view) }
            } else {
                zoomingPaneId = nil
                dividersHeld = false
            }
        }

        // Departed panes go at once (the web removes them).
        for view in departing {
            view.removeFromSuperview()
        }
        departing.removeAll()

        // 4. Terminals for sessions that have none yet, now that bodies have
        // their size; and which bodies are native.
        createTerminals(moved: moved)

        // 5. Dividers: hidden while a pane is maximized, and until a restore
        // has landed.
        applyDividers(snap, size: size, scale: scale, timing: timing)

        // 6. Stacking: the dragged pane, the maximized one or the one flying
        // home, on top.
        restackNow()

        if drag != nil || pendingDrop != nil || dividersDimmed || landingView != nil { reconcileDrag(role) }
        // A settled pane that did not move is fitted now; a moving one when
        // it lands.
        if let unmocked, !unmocked.isMoving() { settleTerminal(unmocked) }
        collectTerminals()
        refreshTerminalDisplay()
        updateFirstResponder(snap)
        updateTintMask()
    }

    /// Move a pane to `target` on `timing` (nil: at once). Its terminal is
    /// refitted once, up front, for where the pane is going, and the picture
    /// from before the refit dissolves into the new one while the frame
    /// moves (`GridPaneView.dissolveBody`): a grow reveals content that is
    /// already laid out, a shrink closes over it, and neither ends with the
    /// content jumping to a new layout when the pane lands.
    func movePane(_ view: GridPaneView, to target: CGRect, timing: MotionTiming?, now: CFTimeInterval = CACurrentMediaTime()) {
        let terminal = fittableTerminal(of: view)
        guard let timing, timing.duration > 0, view.placed else {
            landingTimers.removeValue(forKey: view.paneId)?.cancel()
            view.move(to: target, timing: nil, now: now)
            // Divider drags and window resizes: fit once it holds still.
            if let terminal, terminal.view.frame.size != view.bodySize(for: target.size) {
                terminal.fitWhenSettled(to: view.bodyView)
            }
            if zoomingPaneId == view.paneId { paneLanded(view) }
            return
        }
        let to = view.bodySize(for: target.size)
        var still: CALayer?
        if let terminal, terminal.view.frame.size != to {
            still = terminal.stillLayer()
            terminal.fit(to: to)
        }
        view.move(to: target, timing: timing, now: now)
        if let still { view.dissolveBody(from: still, now: now) }
        scheduleLanding(view)
    }

    /// Wait for a pane's motion to land.
    private func scheduleLanding(_ view: GridPaneView) {
        landingTimers.removeValue(forKey: view.paneId)?.cancel()
        let delay = max(0, view.motion.end - CACurrentMediaTime())
        let work = DispatchWorkItem { [weak self, weak view] in
            MainActor.assumeIsolated {
                guard let self, let view else { return }
                if view.isMoving() {
                    self.scheduleLanding(view)
                } else {
                    self.paneLanded(view)
                }
            }
        }
        landingTimers[view.paneId] = work
        DispatchQueue.main.asyncAfter(deadline: .now() + delay + 0.01, execute: work)
    }

    /// A pane's motion is over: fit its terminal, and end a maximize flight.
    func paneLanded(_ view: GridPaneView) {
        landingTimers.removeValue(forKey: view.paneId)?.cancel()
        settleTerminal(view)
        if zoomingPaneId != view.paneId, view.zooming {
            // Its flight was taken over by another pane's: land plain.
            view.setZooming(false, animated: true)
        }
        if zoomingPaneId == view.paneId {
            zoomingPaneId = nil
            view.setZooming(false, animated: true)
            if dividersHeld {
                dividersHeld = false
                if let snap = snapshot {
                    applyDividers(snap, size: bounds.size, scale: window?.backingScaleFactor ?? 2,
                                  timing: nil)
                    if dividersDimmed { setDividersDimmed(true, animated: false, force: true) }
                }
            }
            restackNow()
        }
        collectTerminals()
        refreshTerminalDisplay()
    }

    /// Bring a pane that was not drawn onto the grid.
    private func appear(_ view: GridPaneView, _ entrance: PaneEntrance, motion: PaneMotion) {
        view.fadingOut = false
        switch entrance {
        case .instant:
            view.setReceded(false, timing: nil)
            fade(view, to: 1, duration: 0)
        case .enter:
            // `pane-enter`: a short fade with a hair of scale.
            view.setReceded(false, timing: nil)
            view.enter(motion: motion)
        case .recede:
            // Restore: rises back to full size over `--pane-zoom` and fades
            // in after the flying pane has cleared most of the distance.
            view.setReceded(true, timing: nil)
            view.setReceded(false, timing: motion.zoomTiming)
            fade(view, to: 1, from: 0, duration: motion.siblingsIn.duration, delay: motion.siblingsInDelay,
                 timing: MotionLayers.timingFunction(motion.siblingsIn.curve))
        }
    }

    /// Fade a pane out where it is (a maximize covering it), then hide it.
    private func fadeOut(_ view: GridPaneView, timing: MotionTiming) {
        view.fadingOut = true
        view.isHidden = false
        fade(view, to: 0, duration: timing.duration, timing: MotionLayers.timingFunction(timing.curve)) { [weak self, weak view] in
            guard let self, let view, view.fadingOut, !view.shown else { return }
            view.fadingOut = false
            view.isHidden = true
            if self.panes[view.paneId] !== view {
                view.removeFromSuperview()
            }
            self.departing.removeAll { $0.superview == nil }
            self.collectTerminals()
            self.refreshTerminalDisplay()
        }
    }

    /// How `model` is drawn besides its own state.
    private func paneChrome(_ model: GridPane, _ snap: GridSnapshot) -> PaneChrome {
        let focusedId = snap.effectiveFocused
        let hoveredLinked = hoveredPaneId.flatMap { id in snap.panes.first { $0.id == id } }?.highlight == .reviewLink
        return PaneChrome(
            focused: focusedId == model.id,
            anyFocused: focusedId != nil,
            maximized: snap.effectiveMaximized == model.id,
            dragActive: draggedPaneId != nil,
            reviewHover: hoveredLinked
        )
    }

    /// Re-draw every pane's chrome from the latest snapshot (a drag began or
    /// ended, which changes how headers look).
    func refreshChrome() {
        guard let snap = snapshot else { return }
        let palette = GridPalette(snap.theme)
        let font = GridFonts.font(family: palette.chromeFontFamily, size: palette.chromeFontSize)
        for model in snap.panes {
            guard let view = panes[model.id] else { continue }
            view.configure(model: model, chrome: paneChrome(model, snap), palette: palette, font: font)
            if view.placed { view.layoutContents(size: view.frame.size) }
        }
    }

    // MARK: - Panes

    private func makePane(_ model: GridPane) -> GridPaneView {
        let view = GridPaneView(model: model)
        let id = model.id
        view.isHidden = true
        view.alphaValue = 0
        view.scrollToBottomButton.onPress = { [weak self, weak view] in
            guard let self, let session = view?.nativeSessionId else { return }
            perform(session: session, action: TerminalAction.scrollToBottom.rawValue)
            perform(session: session, action: "focus")
        }
        view.commandOverlay.onPress = { [weak self, weak view] index, menu, button in
            guard let self, let tab = view?.model.activeTab?.id else { return }
            // A menu opens under the button, its left edges aligned.
            let rect = windowCSSRect(of: button)
            emitChrome(
                .commandPress(pane: id, tab: tab, index: index, menu: menu, x: rect.minX, y: rect.maxY + 4),
                pane: id)
        }
        view.headerView.actions = HeaderActions(
            selectTab: { [weak self] tab in self?.emitChrome(.tabSelect(pane: id, tab: tab), pane: id) },
            closeTab: { [weak self] tab in self?.emitChrome(.tabClose(pane: id, tab: tab), pane: id) },
            newTab: { [weak self] in self?.emitChrome(.tabNew(pane: id), pane: id) },
            minimize: { [weak self] in self?.emitChrome(.paneMinimize(pane: id), pane: id) },
            toggleMaximize: { [weak self] in self?.emitChrome(.paneMaximizeToggle(pane: id), pane: id) },
            close: { [weak self] in self?.emitChrome(.paneClose(pane: id), pane: id) },
            review: { [weak self, weak view] in
                self?.emitChrome(.paneReview(pane: id, tab: view?.model.activeTab?.id), pane: id)
            },
            reference: { [weak self, weak view] in
                self?.emitChrome(.paneReference(pane: id, tab: view?.model.activeTab?.id), pane: id)
            },
            contextMenu: { [weak self, weak view] tab, event in
                guard let self else { return }
                let point = self.windowCSSPoint(event)
                self.emitChrome(.contextMenu(
                    pane: id, tab: tab ?? view?.model.activeTab?.id, x: point.x, y: point.y, area: .header
                ), pane: id)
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
                self?.emitChrome(.tabRename(pane: id, tab: tab, label: label), pane: id)
            },
            renameEnded: { [weak self, weak view] in
                self?.restoreKeyboard(to: view)
            },
            hover: { [weak self] inside in
                guard let self else { return }
                if inside {
                    self.hoveredPaneId = id
                } else if self.hoveredPaneId == id {
                    self.hoveredPaneId = nil
                }
            }
        )
        addSubview(view)
        panes[id] = view
        return view
    }

    /// Order: a dragged pane's slot cover, panes as in the snapshot (a
    /// file-drop target above the rest), then dividers, then the top pane (a
    /// dragged one, else the maximized one or the one flying home), then a
    /// detached tab's landing stand-in and the floating tab.
    private func restack(order: [String], top maximizedTop: String?) {
        let top = draggedPaneId ?? maximizedTop ?? zoomingPaneId
        let raised = Set(panes.filter { $0.value.fileDragHover }.map(\.key))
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
        // Junction handles lie over the ends of the edge handles they join.
        let handles = dividers.sorted {
            ($0.value.isJunction ? 1 : 0, $0.key.divider, $0.key.pane)
                < ($1.value.isJunction ? 1 : 0, $1.key.divider, $1.key.pane)
        }
        for (_, view) in handles {
            view.zRank = rank
            rank += 1
        }
        if let top, let view = panes[top] {
            view.zRank = rank
            rank += 1
        }
        let floating: [GridBaseView] = [landingView].compactMap { $0 } + [tabGhost].compactMap { $0 }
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

    /// Lay out a handle on every pane edge that meets a split, out to the
    /// middle of the gutter, and one where splits of both orientations meet.
    /// The handles move with their panes and stay hidden until a restore
    /// lands.
    private func applyDividers(
        _ snap: GridSnapshot,
        size: CGSize,
        scale: CGFloat,
        timing: MotionTiming?
    ) {
        let showing = snap.effectiveMaximized == nil && !dividersHeld
        let now = CACurrentMediaTime()
        let frames: [(GridPane, CGRect)] = snap.dividers.isEmpty ? [] : snap.panes.filter(\.visible).map { pane in
            let frame = GridGeometry.paneFrame(pane.rect, gridSize: size, gap: snap.gap, maximized: false)
            return (pane, GridGeometry.snap(frame, scale: scale))
        }
        var splits = Set<String>()
        var seen = Set<DividerEdgeKey>()
        for model in snap.dividers where splits.insert(model.id).inserted {
            var representsSplit = true
            for (pane, frame) in frames {
                guard let edge = GridGeometry.dividerEdge(model, pane: pane.rect, frame: frame,
                                                         gridSize: size, gap: snap.gap, scale: scale)
                else { continue }
                let key = DividerEdgeKey(divider: model.id, pane: pane.id)
                guard seen.insert(key).inserted else { continue }
                let view = dividers[key] ?? makeDivider(model, key: key)
                view.configure(model: model, representsSplit: representsSplit)
                representsSplit = false
                view.gridSize = size
                let target = GridGeometry.flip(edge, height: size.height)
                placeDivider(view, at: target, showing: showing, timing: timing, now: now)
            }
        }
        for junction in GridGeometry.dividerJunctions(snap.dividers) where !frames.isEmpty {
            let key = DividerEdgeKey(divider: junction.id, pane: "")
            guard seen.insert(key).inserted else { continue }
            let view = dividers[key] ?? makeDivider(junction.dividers[0], key: key)
            view.configure(junction: junction.dividers)
            view.gridSize = size
            let rect = GridGeometry.junctionRect(junction, gridSize: size, gap: snap.gap, scale: scale)
            placeDivider(view, at: GridGeometry.flip(rect, height: size.height),
                         showing: showing, timing: timing, now: now)
        }
        for (key, view) in dividers where !seen.contains(key) {
            view.removeFromSuperview()
            dividers[key] = nil
        }
    }

    private func placeDivider(
        _ view: GridDividerView, at target: CGRect, showing: Bool, timing: MotionTiming?, now: CFTimeInterval
    ) {
        let wasShown = view.shown && view.placed
        view.shown = showing
        defer { view.targetFrame = target }
        if !showing {
            view.isHidden = true
            view.cancelResize()
        } else if !wasShown {
            MotionLayers.stop(view)
            place(view, target, animated: false)
            view.isHidden = false
            fade(view, to: dividersDimmed ? 0 : 1, duration: 0)
        } else if target != view.targetFrame || view.frame != target {
            let before = MotionLayers.capture(view)
            if timing == nil { MotionLayers.stop(view) }
            place(view, target, animated: false)
            if let timing { MotionLayers.animate(root: view, from: before, timing: timing, start: now) }
        }
    }

    private func makeDivider(_ model: GridDivider, key: DividerEdgeKey) -> GridDividerView {
        let view = GridDividerView(model: model)
        view.isHidden = true
        view.onMove = { [weak self] divider, position in
            self?.emit(.dividerMove(path: divider.path, index: divider.index, position: position))
        }
        view.onReset = { [weak self] divider in
            self?.emit(.dividerReset(path: divider.path, index: divider.index))
        }
        view.onRelease = { [weak self] event in self?.updatePointerCursor(at: event.locationInWindow) }
        addSubview(view)
        dividers[key] = view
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
                if moved.contains(session), !pane.isMoving(), terminal.isDisplayed {
                    terminal.fit(to: body)
                }
                continue
            }
            guard pane.placed, body.width >= 1, body.height >= 1,
                  let backing = gridSessions.claim(session)
            else { continue }
            // Its surface's first size report is Ghostty's default, not the
            // pane's: hold reports until the real one (`firstSizeKnown`).
            gridSessions.awaitFirstSize(session)
            let terminal = GridTerminal(
                sessionId: session, session: backing,
                controller: surfaceController(forLimit: TerminalScrollback.limitBytes), size: body,
                controllerSource: { [weak self] limit in self?.surfaceController(forLimit: limit) }
            )
            terminals[session] = terminal
            gridSessions.noteLimit(session, terminal.limit)
            wire(terminal)
            terminal.host(in: pane.bodyView)
            // Hosted in a window, Ghostty has built its surface by now, or
            // refused it (contract 9).
            terminal.checkSurface()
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
            if let search = terminal.search {
                emit(.searchResult(sessionId: id, query: search.query, total: 0, index: -1))
            }
            gridSessions.watchOutput(id, false)
            pane?.setFileDragHover(false)
            keyboard.terminalGone(id)
            terminals.removeValue(forKey: id)?.tearDown()
            gridSessions.release(id)
            claimedSessions.remove(id)
        }
        // Named once, never shown, gone now: release its buffered output.
        for id in claimedSessions where wantedSessions[id] == nil && terminals[id] == nil {
            gridSessions.release(id)
            claimedSessions.remove(id)
        }
        pruneControllers()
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
            if displayed, !wasDisplayed, !pane.isMoving() {
                // Whatever moved while it was hidden is final now.
                terminal.fit(to: pane.bodySize(for: pane.targetFrame.size))
            }
        }
        for pane in panes.values { refreshScrollToBottom(in: pane) }
        refreshCommandButtons()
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
        // Web UI over this terminal holds the keyboard (`blur`) until it
        // gives it back; the focus moving to any other terminal ends that.
        let mayTake = keyboard.focusChanged(pane: key.pane, session: key.session)
        // A tab label being edited keeps the keyboard; it hands it back
        // itself when it closes.
        if isRenaming { return }
        if let session, let terminal = terminals[session], terminal.isDisplayed {
            if mayTake { window?.makeFirstResponder(terminal.view) }
        } else if let responder = window?.firstResponder as? NSView, responder.isDescendant(of: self) {
            window?.makeFirstResponder(webView())
        }
    }

    /// The window's webview; its content view when there is none. The app's
    /// is a subclass with a name of its own (wry's `WryWebView`), so the
    /// type decides; the name only finds the stand-in of the tests.
    func webView() -> NSView? {
        guard let content = window?.contentView else { return nil }
        func search(_ view: NSView, depth: Int) -> NSView? {
            if view is WKWebView || NSStringFromClass(type(of: view)).contains("WKWebView") { return view }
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

    // MARK: Resize cursor

    // Nothing under the grid sets the pointer back once a handle has changed
    // it (the terminals set none; the webview only when its own changes), so
    // the grid follows the pointer itself: the resize cursor over a handle,
    // the arrow again the moment it leaves one.

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let pointerTracking { removeTrackingArea(pointerTracking) }
        let area = NSTrackingArea(
            rect: .zero,
            options: [.mouseMoved, .mouseEnteredAndExited, .activeInActiveApp, .inVisibleRect],
            owner: self
        )
        addTrackingArea(area)
        pointerTracking = area
    }

    override func mouseMoved(with event: NSEvent) { updatePointerCursor(at: event.locationInWindow) }
    override func mouseEntered(with event: NSEvent) { updatePointerCursor(at: event.locationInWindow) }
    override func mouseExited(with event: NSEvent) { updatePointerCursor(at: event.locationInWindow) }

    /// The handle the window would give a press at `location` (window
    /// coordinates) to: none under a web cut-out or a raised pane.
    func resizeHandle(at location: CGPoint) -> GridDividerView? {
        guard let content = window?.contentView else { return nil }
        let point = content.superview?.convert(location, from: nil) ?? location
        guard let handle = content.hitTest(point) as? GridDividerView, handle.isDescendant(of: self)
        else { return nil }
        return handle
    }

    func updatePointerCursor(at location: CGPoint) {
        // A drag keeps its cursor wherever the pointer goes.
        guard !dividers.values.contains(where: \.isResizing) else { return }
        if let handle = resizeHandle(at: location) {
            handle.cursor.set()
            showsResizeCursor = true
        } else if showsResizeCursor {
            showsResizeCursor = false
            NSCursor.arrow.set()
        }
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
        // A press in a pane takes the keyboard back from web UI (`blur`).
        keyboard.pointerDown()
        emit(.focus(pane: pane.paneId, tab: pane.model.activeTab?.id))
        let inHeader = hit.isDescendant(of: pane.headerView)
        let onControl = inHeader && isControl(hit)
        let inBody = hit.isDescendant(of: pane.bodyView)
        if event.type == .leftMouseDown, event.clickCount == 2, (inHeader && !onControl) || inBody,
           !pane.model.spotlight
        {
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

    func enclosingPane(of view: NSView) -> GridPaneView? {
        var current: NSView? = view
        while let candidate = current, candidate !== self {
            if let pane = candidate as? GridPaneView { return pane }
            current = candidate.superview
        }
        return nil
    }

    /// An event's location in window CSS px (top-left of the content).
    func windowCSSPoint(_ event: NSEvent) -> CGPoint {
        guard let content = window?.contentView else { return .zero }
        let point = content.convert(event.locationInWindow, from: nil)
        return CGPoint(x: point.x, y: content.isFlipped ? point.y : content.bounds.height - point.y)
    }

    /// A view's bounds in window CSS pixels (top-left origin), as the web
    /// places things.
    func windowCSSRect(of view: NSView) -> CGRect {
        guard let content = window?.contentView else { return .zero }
        let rect = content.convert(view.bounds, from: view)
        let top = content.isFlipped ? rect.minY : content.bounds.height - rect.maxY
        return CGRect(x: rect.minX, y: top, width: rect.width, height: rect.height)
    }

    // MARK: - Inspection

    /// The view of a pane in the latest snapshot.
    func paneView(_ id: String) -> GridPaneView? { panes[id] }

    /// The handle that represents this split in the latest snapshot.
    func dividerView(_ id: String) -> GridDividerView? {
        dividers.values.first { $0.model.id == id && $0.representsSplit }
    }

    /// Views on the grid besides its panes, dividers, the slot cover, a
    /// detached tab's stand-in and the floating tab: none (inspection for
    /// tests — a drag draws no guides or grip pills).
    var dragExtras: [NSView] {
        subviews.filter { view in
            !(view is GridPaneView) && !(view is GridDividerView) && !(view is TabGhostView)
                && view !== slotCover
        }
    }

    // MARK: - Teardown

    func tearDown() {
        searchRefresh?.cancel()
        searchRefresh = nil
        commandScan?.cancel()
        commandScan = nil
        for timer in landingTimers.values { timer.cancel() }
        landingTimers.removeAll()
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
            // An open search is answered as over, as when one terminal goes.
            if let search = terminal.search {
                emit(.searchResult(sessionId: id, query: search.query, total: 0, index: -1))
            }
            terminal.tearDown()
            gridSessions.watchOutput(id, false)
            gridSessions.remove(id)
        }
        // Named but never shown (no terminal yet): their buffered output goes
        // too, or it would keep growing for a grid that is gone.
        for id in claimedSessions where terminals[id] == nil {
            gridSessions.remove(id)
        }
        claimedSessions.removeAll()
        keyboard = KeyboardHandoff()
        terminals.removeAll()
        deepControllers.removeAll()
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
