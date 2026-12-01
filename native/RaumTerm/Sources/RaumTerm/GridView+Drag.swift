import AppKit

// Drag and drop of panes and tabs (`native/PLAN.md`, "Native drag
// behaviour" of waves 2 and 3), the native counterpart of
// `frontend/src/lib/paneDnD.ts` and the tab-strip drag in `pane-header.tsx`.
//
// A left press on a header is tracked by the header's views and forwarded
// here in grid points (top-left origin). Past a 4 px threshold it becomes a
// drag of the whole pane (from the header's empty area, or a tab of a
// one-tab pane) or of one tab.
//
// A pane lifts and follows the pointer as a mock card (its frame and header,
// the harness icon for a body; the terminal underneath keeps its size), and
// every other pane shrinks a hair (`.dnd-active`); grip anchors mark every
// seam. When the pointer settles on a landing (`DragHover`: the web's
// zones, hysteresis and dwell, hit-tested against the real layout), the grid
// sends `drag-hover`. The web answers with a preview snapshot (`drag` set) in
// which every pane sits where the drop would put it: the other panes move
// there, and the dragged card snaps into its own landing slot at its final
// size while the button is still down. Leaving the
// landing lets go (`drag-hover` with `zone: null`): the pane follows the
// pointer again and the web restores the layout.
//
// A tab floats with the pointer: along its strip it reorders, with its
// neighbours sliding aside; over another pane's header it inserts there;
// over a pane's edge or the grid's edge it detaches into a pane of its own,
// previewed like a pane drag, with a stand-in pane at its landing.
//
// The release commits a landing that engaged (`drag-end` committed, then
// the drop event); when it was snapped, nothing moves, and the snapshot that
// answers the drop puts the terminal back, refitted once. A cancel puts it
// back at the size it had. Escape, or a release
// anywhere else, cancels (`drag-end` not committed) and everything animates
// back. A drop waits for the snapshot that settles it and is undone if none
// arrives within `answerTimeout`; a `drag-hover` that gets no answer in that
// time does not snap, and a preview nobody takes back is restored by the
// grid itself, so nothing gets stuck.

/// A left press on a header that may become a drag.
struct GridPress {
    var pane: String
    /// The pressed tab; nil for the header's empty area.
    var tab: String?
    /// The pointer at the press, grid points, top-left origin.
    var start: CGPoint
}

/// Where a dragged tab would go.
enum TabDropMode: Equatable {
    /// Its own strip, landing at this index.
    case reorder(index: Int)
    /// Another pane's strip, inserted at this index.
    case insert(pane: String, index: Int)
    /// A pane of its own on this landing (under the pointer; it may not have
    /// engaged yet).
    case detach(DropTarget)
}

/// A drag in flight.
struct GridDrag {
    enum Kind: Equatable {
        case pane
        case tab(String)
    }

    var kind: Kind
    /// The source pane (for a tab drag, the tab's pane).
    var pane: String
    /// The pointer at the press, grid points, top-left origin.
    var start: CGPoint
    /// The dragged view's frame (grid coordinates) when the drag began: the
    /// pane, or the floating tab.
    var origin: CGRect
    /// The pointer now, grid points, top-left origin.
    var pointer: CGPoint
    /// A tab drag: the tab's index in its strip, and where it would go.
    var tabIndex = 0
    var tabMode: TabDropMode?
    /// The landing under the pointer, with the web's hysteresis and dwell.
    var hover = DragHover()
    /// The landing a `drag-hover` announced and has not taken back.
    var announced: DropTarget?
    /// The web's preview of `announced` is showing: the dragged pane (or the
    /// tab's stand-in) sits in its landing slot.
    var snapped = false
    /// `announced` got no preview in time, or the web dropped it: it does not
    /// snap, and the release does not commit it.
    var refused = false
    /// Some `drag-hover` was sent, so a `drag-end` closes the drag.
    var hoverSent = false

    init(kind: Kind, pane: String, start: CGPoint, origin: CGRect, tabIndex: Int = 0, tabMode: TabDropMode? = nil) {
        self.kind = kind
        self.pane = pane
        self.start = start
        self.origin = origin
        pointer = start
        self.tabIndex = tabIndex
        self.tabMode = tabMode
    }

    /// The landing under the pointer (it may not have engaged yet).
    var target: DropTarget? { hover.hovered }

    /// The dragged tab of a tab drag.
    var tabId: String? {
        if case let .tab(id) = kind { return id }
        return nil
    }

    /// What a release would land on: the engaged landing, unless the web
    /// refused its preview.
    var releaseTarget: DropTarget? {
        guard let engaged = hover.engaged else { return nil }
        return refused && engaged == announced ? nil : engaged
    }

    var hoverKind: GridEvent.DragKind { kind == .pane ? .pane : .tab }
}

/// A drop the web was told about, waiting for the snapshot that settles it.
struct PendingDrop {
    enum Kind {
        /// The pane, and its slot in the real layout (to go back to if no
        /// snapshot comes).
        case pane(id: String, slot: CGRect)
        /// The tab; `landed`: its drop was snapped, and a stand-in pane shows
        /// where its new pane appears.
        case tab(id: String, landed: Bool)
    }

    var kind: Kind
    var fallback: DispatchWorkItem
}

/// What a snapshot is to the drag in flight (contract 5).
enum SnapshotRole: Equatable {
    /// The layout as it is (or, right after a committed release, as the drop
    /// makes it).
    case layout
    /// The preview the drag in flight asked for.
    case preview
    /// A preview nobody asked for (any more): drawn with the real geometry.
    case stalePreview
}

extension GridView {
    static let dragThreshold: CGFloat = 4
    /// A tab stays in its strip while the pointer is this close above or
    /// below it (`DETACH_PX` in `pane-header.tsx`).
    static let detachMargin: CGFloat = 24
    /// The settle, snap and cancel motion (`--motion-ease`, 160 ms, as the
    /// web's reflow and FLIP).
    nonisolated static let settleDuration = 0.16
    /// How long the grid waits for the snapshot that answers a drop, a
    /// `drag-hover`, or the end of a preview, before it stops waiting.
    static let answerTimeout = 0.6
    /// A landing held this long gets its `drag-hover` again: the web drops
    /// a preview that has had none for 5 s (`native/PLAN.md`, contract 5).
    static let keepAliveInterval = 2.0

    var isDragging: Bool { drag != nil }

    /// The pane being dragged, if a pane drag is in flight.
    var draggedPaneId: String? {
        guard let drag, drag.kind == .pane else { return nil }
        return drag.pane
    }

    /// An event's location in grid points, top-left origin.
    func gridPoint(_ event: NSEvent) -> CGPoint {
        let local = convert(event.locationInWindow, from: nil)
        return CGPoint(x: local.x, y: bounds.height - local.y)
    }

    private func snapped(_ point: CGPoint) -> CGPoint {
        let scale = window?.backingScaleFactor ?? 2
        return CGPoint(x: (point.x * scale).rounded() / scale, y: (point.y * scale).rounded() / scale)
    }

    // MARK: - Press → drag

    func pressBegan(pane: String, tab: String?, at point: CGPoint) {
        guard drag == nil else { return }
        swallowRelease = false
        press = GridPress(pane: pane, tab: tab, start: point)
    }

    func pressMoved(to point: CGPoint, time: TimeInterval = CACurrentMediaTime()) {
        if drag != nil {
            updateDrag(point, at: time)
            return
        }
        guard let press else { return }
        let dx = point.x - press.start.x
        let dy = point.y - press.start.y
        guard dx * dx + dy * dy >= GridView.dragThreshold * GridView.dragThreshold else { return }
        self.press = nil
        guard let snapshot, let model = snapshot.panes.first(where: { $0.id == press.pane }),
              model.draggable, let view = panes[press.pane], view.shown, !view.isHidden, !isRenaming
        else { return }
        // A drop still waiting for its snapshot is settled first.
        resolvePendingDrop(bySnapshot: false)
        if let tab = press.tab, model.tabs.count > 1, model.tabs.contains(where: { $0.id == tab }) {
            beginTabDrag(view, tab: tab, model: model, start: press.start)
        } else if snapshot.effectiveMaximized == nil {
            beginPaneDrag(view, start: press.start)
        } else {
            return
        }
        updateDrag(point, at: time)
    }

    /// The press ended at `point`. True when it was a drag (dropped or
    /// cancelled), so it is not also a click.
    @discardableResult
    func pressEnded(at point: CGPoint, time: TimeInterval = CACurrentMediaTime()) -> Bool {
        press = nil
        if swallowRelease {
            swallowRelease = false
            return true
        }
        guard drag != nil else { return false }
        // The release lands where the pointer is now, as the web runs its
        // state machine once more on pointerup (no event for it: the drag
        // ends right here).
        updateDrag(point, at: time, releasing: true)
        guard let drag else {
            // Cancelled by that last move (its pane went away).
            swallowRelease = false
            return true
        }
        self.drag = nil
        stopDragTimers()
        NSCursor.arrow.set()
        updateShrink()
        let landing = drag.releaseTarget
        switch drag.kind {
        case .pane:
            if let landing {
                emit(.dragEnd(committed: true))
                emit(.paneDrop(source: drag.pane, target: landing.pane, zone: landing.zone))
                paneDropped(drag)
            } else {
                emit(.dragEnd(committed: false))
                cancelPaneDrag(drag)
            }
        case let .tab(tab):
            if case .detach? = drag.tabMode, let landing {
                emit(.dragEnd(committed: true))
                emit(.tabDetach(tab: tab, fromPane: drag.pane, target: landing.pane, zone: landing.zone))
                tabDropped(tab, landed: drag.snapped && landingView != nil)
                return true
            }
            switch drag.tabMode {
            case let .reorder(index)? where index != drag.tabIndex:
                endTabPreview(drag)
                emit(.tabMove(tab: tab, fromPane: drag.pane, toPane: drag.pane, toIndex: index))
                tabDropped(tab, landed: false)
            case let .insert(pane, index)?:
                endTabPreview(drag)
                emit(.tabMove(tab: tab, fromPane: drag.pane, toPane: pane, toIndex: index))
                tabDropped(tab, landed: false)
            default:
                endTabPreview(drag)
                settleTabGhost(tab: tab)
            }
        }
        return true
    }

    /// Cancel the drag in flight (Escape, or its pane went away): everything
    /// animates back.
    func cancelDrag() {
        press = nil
        guard let drag else { return }
        self.drag = nil
        stopDragTimers()
        swallowRelease = true
        NSCursor.arrow.set()
        updateShrink()
        switch drag.kind {
        case .pane:
            emit(.dragEnd(committed: false))
            cancelPaneDrag(drag)
        case let .tab(tab):
            endTabPreview(drag)
            settleTabGhost(tab: tab)
        }
    }

    private func updateDrag(_ point: CGPoint, at time: TimeInterval, releasing: Bool = false) {
        guard var drag else { return }
        drag.pointer = point
        let change: DragHover.Change?
        switch drag.kind {
        case .pane:
            guard let view = panes[drag.pane] else {
                cancelDrag()
                return
            }
            change = drag.hover.move(
                to: point, at: time, gridSize: bounds.size, candidates: dropCandidates(excluding: drag.pane))
            self.drag = drag
            if !drag.snapped { follow(view) }
        case let .tab(tab):
            guard let ghost = tabGhost, let source = panes[drag.pane] else {
                cancelDrag()
                return
            }
            let strip = tabStripMode(at: point, tab: tab, source: source)
            if strip != nil {
                change = drag.hover.reset(at: time)
            } else {
                // Off the strips: a pane of its own, on any pane's edge (its
                // own pane's too: that splits it) or the grid's.
                change = drag.hover.move(
                    to: point, at: time, gridSize: bounds.size, candidates: dropCandidates(excluding: nil))
            }
            let mode = strip ?? drag.hover.hovered.map(TabDropMode.detach)
            var origin = CGPoint(
                x: drag.origin.minX + point.x - drag.start.x,
                y: drag.origin.minY - (point.y - drag.start.y))
            // Along its own strip the tab slides; elsewhere it floats.
            if case .reorder = mode { origin.y = drag.origin.minY }
            ghost.setFrameOrigin(snapped(origin))
            let modeChanged = mode != drag.tabMode
            drag.tabMode = mode
            self.drag = drag
            if modeChanged { applyTabMode(mode, tab: tab, source: drag.pane) }
        }
        NSCursor.closedHand.set()
        guard !releasing else { return }
        if let change { landingChanged(change) }
        scheduleDwell()
    }

    // MARK: - Landing: dwell, announce, withdraw

    private func landingChanged(_ change: DragHover.Change) {
        switch change {
        case let .engage(target): announce(target)
        case .disengage: withdraw()
        }
    }

    /// The pointer held still on a landing for the dwell (the dwell timer
    /// calls this; tests call it with their own clock).
    func dwellElapsed(at time: TimeInterval = CACurrentMediaTime()) {
        dwellTimer = nil
        guard var drag else { return }
        let change = drag.hover.tick(at: time)
        self.drag = drag
        if let change { landingChanged(change) }
        scheduleDwell()
    }

    private func scheduleDwell() {
        dwellTimer?.cancel()
        dwellTimer = nil
        guard let deadline = drag?.hover.deadline else { return }
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.dwellElapsed() }
        }
        dwellTimer = work
        DispatchQueue.main.asyncAfter(deadline: .now() + max(0, deadline - CACurrentMediaTime()), execute: work)
    }

    /// The landing engaged: ask the web to preview it.
    private func announce(_ target: DropTarget) {
        guard var drag else { return }
        drag.announced = target
        drag.refused = false
        drag.hoverSent = true
        self.drag = drag
        ignoresPreviews = false
        restoreTimer?.cancel()
        restoreTimer = nil
        emit(.dragHover(
            kind: drag.hoverKind, source: drag.pane, tab: drag.tabId, target: target.pane, zone: target.zone))
        // The web's guides give way once a landing arms.
        hideAnchors(animated: true)
        hoverTimer?.cancel()
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.hoverUnanswered(target) }
        }
        hoverTimer = work
        DispatchQueue.main.asyncAfter(deadline: .now() + GridView.answerTimeout, execute: work)
        scheduleKeepAlive(target)
    }

    private func scheduleKeepAlive(_ target: DropTarget) {
        keepAliveTimer?.cancel()
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.keepAlive(target) }
        }
        keepAliveTimer = work
        DispatchQueue.main.asyncAfter(deadline: .now() + GridView.keepAliveInterval, execute: work)
    }

    /// The landing is still held (the keep-alive timer calls this): say so
    /// again, so the web keeps its preview. It changes nothing else.
    func keepAlive(_ target: DropTarget) {
        keepAliveTimer = nil
        guard let drag, drag.announced == target else { return }
        emit(.dragHover(
            kind: drag.hoverKind, source: drag.pane, tab: drag.tabId, target: target.pane, zone: target.zone))
        scheduleKeepAlive(target)
    }

    /// No preview answered `target` in time (the timer calls this): it does
    /// not snap, and the release does not commit it.
    func hoverUnanswered(_ target: DropTarget) {
        hoverTimer = nil
        guard var drag, drag.announced == target, !drag.snapped else { return }
        drag.refused = true
        self.drag = drag
        showDragAnchors()
        restoreIfPreviewing()
    }

    /// The landing let go: un-snap and ask the web for the real layout.
    private func withdraw() {
        guard var drag else { return }
        let wasSnapped = drag.snapped
        drag.announced = nil
        drag.snapped = false
        drag.refused = false
        self.drag = drag
        hoverTimer?.cancel()
        hoverTimer = nil
        keepAliveTimer?.cancel()
        keepAliveTimer = nil
        emit(.dragHover(kind: drag.hoverKind, source: drag.pane, tab: drag.tabId, target: nil, zone: nil))
        if wasSnapped { unsnap() }
        showDragAnchors()
        scheduleRestore()
    }

    private func stopDragTimers() {
        dwellTimer?.cancel()
        dwellTimer = nil
        hoverTimer?.cancel()
        hoverTimer = nil
        keepAliveTimer?.cancel()
        keepAliveTimer = nil
    }

    // MARK: - Snapshots during a drag

    /// What `snap` is to the drag in flight: a preview is taken only while
    /// the drag has announced a landing of its own source; right after a
    /// committed release it is the layout the drop makes; anything else is
    /// stale.
    func snapshotRole(_ snap: GridSnapshot) -> SnapshotRole {
        guard let preview = snap.drag else { return .layout }
        if ignoresPreviews { return .stalePreview }
        if let drag {
            return drag.announced != nil && preview.source == drag.pane ? .preview : .stalePreview
        }
        return pendingDrop != nil ? .layout : .stalePreview
    }

    /// `snap` with every pane and divider where the real layout has them
    /// (panes the real layout does not know keep theirs), and no preview.
    func withRealGeometry(_ snap: GridSnapshot) -> GridSnapshot {
        var copy = snap
        copy.drag = nil
        guard let real = realSnapshot else { return copy }
        var rects: [String: LayoutRect] = [:]
        for pane in real.panes where rects[pane.id] == nil {
            rects[pane.id] = pane.rect
        }
        for index in copy.panes.indices {
            if let rect = rects[copy.panes[index].id] { copy.panes[index].rect = rect }
        }
        copy.dividers = real.dividers
        return copy
    }

    /// Called at the end of `apply` while a drag or drop is in flight: drop
    /// the drag if its source went away, snap into or out of a preview, keep
    /// the drag look on top of what the snapshot changed, and settle a drop
    /// the snapshot answered.
    func reconcileDrag(_ role: SnapshotRole) {
        if let drag {
            let view = panes[drag.pane]
            var gone = view == nil || view?.shown != true
            // A preview may move the tab (against contract 5); only the real
            // layout says it is gone.
            if case let .tab(tab) = drag.kind, role == .layout, view?.headerView.tabView(tab) == nil {
                gone = true
            }
            if gone {
                cancelDrag()
            } else {
                switch role {
                case .preview: previewArrived()
                case .layout: layoutArrived()
                case .stalePreview: break
                }
            }
        }
        if pendingDrop != nil { resolvePendingDrop(bySnapshot: true) }
        updateShrink()
        if dividersDimmed {
            for view in dividers.values {
                view.layer?.removeAnimation(forKey: "opacity")
                view.alphaValue = 0
            }
        }
        restackNow()
    }

    /// The preview the drag asked for is showing: `apply` moved every pane
    /// there (the dragged one into its landing slot); put on the snapped look.
    private func previewArrived() {
        guard var drag else { return }
        hoverTimer?.cancel()
        hoverTimer = nil
        restoreTimer?.cancel()
        restoreTimer = nil
        let first = !drag.snapped
        drag.snapped = true
        drag.refused = false
        self.drag = drag
        hideAnchors(animated: true)
        switch drag.kind {
        case .pane:
            guard first, let view = panes[drag.pane] else { return }
            view.setLifted(false, animated: true)
            view.setSnapped(true, animated: true, pop: true)
            hideSlotCover(animated: true)
        case let .tab(tab):
            showLanding(tab: tab)
        }
    }

    /// The real layout arrived mid-drag. If a preview was showing, the web
    /// dropped it: back to following the pointer, and the release will not
    /// commit it. The landing under the pointer is classified again, since
    /// the panes it is tested against may have changed.
    private func layoutArrived() {
        guard var drag else { return }
        if drag.snapped {
            drag.snapped = false
            drag.refused = true
            self.drag = drag
            unsnap()
        }
        if drag.kind == .pane, let slot = realSlot(drag.pane) {
            showSlotCover(slot, animated: true)
        }
        showDragAnchors()
        updateDrag(drag.pointer, at: CACurrentMediaTime())
    }

    /// Leave the landing slot: the pane lifts again and glides back under
    /// the pointer at its own size; a tab's stand-in goes.
    private func unsnap() {
        guard let drag else { return }
        switch drag.kind {
        case .pane:
            guard let view = panes[drag.pane] else { return }
            view.setSnapped(false, animated: true)
            view.setLifted(true, animated: true, size: drag.origin.size)
            if let slot = realSlot(drag.pane) { view.targetFrame = slot }
            glide(view, to: followFrame(drag))
        case .tab:
            hideLanding(animated: true)
        }
    }

    private func scheduleRestore() {
        restoreTimer?.cancel()
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.restoreIfPreviewing() }
        }
        restoreTimer = work
        DispatchQueue.main.asyncAfter(deadline: .now() + GridView.answerTimeout, execute: work)
    }

    /// The grid still shows a preview nobody wants (the web never answered a
    /// `drag-hover` with `zone: null`, a `drag-end`, or a drop): put the real
    /// layout back.
    func restoreIfPreviewing() {
        restoreTimer?.cancel()
        restoreTimer = nil
        guard let current = snapshot, current.drag != nil, drag?.snapped != true else { return }
        var restored = withRealGeometry(current)
        restored.animate = GridAnimation(durationMs: GridView.settleDuration * 1000)
        apply(restored)
    }

    // MARK: - Targets

    /// Every drawn pane of the real layout as a drop candidate, or nil when
    /// the snapshot does not take drops (or a pane is maximized, so no other
    /// is drawn). The real layout, not the previewed one: the web hit-tests
    /// against it too, so a preview never moves what the pointer is over.
    private func dropCandidates(excluding excluded: String?) -> [DropCandidate]? {
        guard let real = realSnapshot ?? snapshot, real.dropTargets, real.effectiveMaximized == nil
        else { return nil }
        let size = bounds.size
        return real.panes
            .filter { real.isShown($0) && $0.id != excluded }
            .map { DropCandidate(id: $0.id, rect: GridGeometry.project($0.rect, onto: size)) }
    }

    /// `rect` (layout units) as a pane frame of this grid, in grid
    /// coordinates (bottom-left origin), on the pixel grid.
    private func gridFrame(_ rect: LayoutRect, gap: Double, maximized: Bool = false) -> CGRect {
        let scale = window?.backingScaleFactor ?? 2
        let topLeft = GridGeometry.snap(
            GridGeometry.paneFrame(rect, gridSize: bounds.size, gap: gap, maximized: maximized), scale: scale)
        return GridGeometry.flip(topLeft, height: bounds.height)
    }

    /// A pane's frame in the real layout (grid coordinates), or nil.
    func realSlot(_ id: String) -> CGRect? {
        guard let real = realSnapshot ?? snapshot, let model = real.panes.first(where: { $0.id == id }),
              real.isShown(model)
        else { return nil }
        return gridFrame(model.rect, gap: real.gap, maximized: real.effectiveMaximized == id)
    }

    /// A pane's header in the real layout, grid points, top-left origin.
    private func realHeaderRect(_ id: String, headerHeight: Double) -> CGRect? {
        guard let slot = realSlot(id) else { return nil }
        let frame = GridGeometry.flip(slot, height: bounds.height)
        return GridGeometry.headerRect(frameSize: frame.size, headerHeight: headerHeight)
            .offsetBy(dx: frame.minX, dy: frame.minY)
    }

    /// Where a strip of `count` tabs in a header at `rect` (grid points,
    /// top-left) would put each tab.
    private func slotFrames(_ header: HeaderView, in rect: CGRect, count: Int) -> [CGRect] {
        header.slotFrames(count: count, size: rect.size).map { $0.offsetBy(dx: rect.minX, dy: rect.minY) }
    }

    /// A tab over a strip: its own (reorder) or another pane's (insert); nil
    /// elsewhere. Strips are where the real layout has them.
    private func tabStripMode(at point: CGPoint, tab: String, source: GridPaneView) -> TabDropMode? {
        guard let real = realSnapshot ?? snapshot else { return nil }
        let headerHeight = GridPalette(real.theme).headerHeight
        if let own = realHeaderRect(source.paneId, headerHeight: headerHeight),
           own.insetBy(dx: 0, dy: -GridView.detachMargin).contains(point)
        {
            let slots = slotFrames(source.headerView, in: own, count: source.model.tabs.count)
            return .reorder(index: TabDragLayout.insertionIndex(x: point.x, slots: slots))
        }
        guard real.dropTargets, real.effectiveMaximized == nil else { return nil }
        // Another strip takes the tab only where the web can move it: a pane
        // of the same kind, and a tab with a session.
        guard source.model.tabs.first(where: { $0.id == tab })?.sessionId != nil else { return nil }
        for model in real.panes where model.id != source.paneId && real.isShown(model) {
            guard model.kind == source.model.kind, let other = panes[model.id],
                  let header = realHeaderRect(model.id, headerHeight: headerHeight), header.contains(point)
            else { continue }
            let slots = slotFrames(other.headerView, in: header, count: other.model.tabs.count + 1)
            return .insert(pane: model.id, index: TabDragLayout.insertionIndex(x: point.x, slots: slots))
        }
        return nil
    }

    // MARK: - Pane drag

    private func beginPaneDrag(_ view: GridPaneView, start: CGPoint) {
        cancelFrameAnimations(view)
        view.flight = nil
        drag = GridDrag(kind: .pane, pane: view.paneId, start: start, origin: view.frame)
        showSlotCover(view.targetFrame)
        view.setMock(true)
        refreshTerminalDisplay()
        view.setLifted(true, animated: true)
        updateShrink()
        setDividersDimmed(true, animated: true)
        showDragAnchors()
        refreshChrome()
        restackNow()
        NSCursor.closedHand.set()
    }

    /// The pane's frame under the pointer: where it was picked up, moved by
    /// the pointer, at its own size.
    private func followFrame(_ drag: GridDrag) -> CGRect {
        // Grid coordinates grow upward; the pointer's top-left ones down.
        let origin = CGPoint(
            x: drag.origin.minX + drag.pointer.x - drag.start.x,
            y: drag.origin.minY - (drag.pointer.y - drag.start.y))
        return CGRect(origin: snapped(origin), size: drag.origin.size)
    }

    /// Keep a lifted pane under the pointer. While it is still gliding back
    /// from its landing slot, the glide aims at the pointer instead.
    private func follow(_ view: GridPaneView) {
        guard let drag else { return }
        let frame = followFrame(drag)
        if let flight = view.flight {
            let remaining = flight.start + flight.duration - CACurrentMediaTime()
            if remaining > 0.01 {
                glide(view, to: frame, duration: remaining)
                return
            }
            cancelFrameAnimations(view)
            view.flight = nil
        }
        if view.frame.size != frame.size {
            view.frame = frame
            view.layoutContents(size: frame.size, animated: false)
            settleTerminal(view)
        } else {
            view.setFrameOrigin(frame.origin)
        }
    }

    /// Committed: the pane stays where it is (when snapped, that is already
    /// its landing slot), and the snapshot that answers the drop settles it.
    private func paneDropped(_ drag: GridDrag) {
        hideAnchors(animated: true)
        refreshChrome()
        guard let view = panes[drag.pane] else {
            hideSlotCover(animated: true)
            setDividersDimmed(false, animated: true)
            return
        }
        let slot = realSlot(drag.pane) ?? view.targetFrame
        if drag.snapped {
            view.setSnapped(false, animated: true)
        } else {
            view.setLifted(false, animated: true)
            view.targetFrame = view.frame
        }
        schedulePendingDrop(.pane(id: drag.pane, slot: slot))
    }

    private func cancelPaneDrag(_ drag: GridDrag) {
        hideAnchors(animated: true)
        refreshChrome()
        if drag.hoverSent { expectRestore() }
        // The terminal comes back as it was: same size, no refit.
        panes[drag.pane]?.setMock(false)
        refreshTerminalDisplay()
        guard let view = panes[drag.pane], view.shown, !view.isHidden else {
            panes[drag.pane]?.setLifted(false, animated: false)
            panes[drag.pane]?.setSnapped(false, animated: false)
            hideSlotCover(animated: false)
            setDividersDimmed(false, animated: false)
            restackNow()
            return
        }
        view.setLifted(false, animated: true)
        view.setSnapped(false, animated: true)
        returnPane(view, to: realSlot(drag.pane) ?? view.targetFrame)
        restackNow()
    }

    /// A previewing drag ended without a drop: previews still in flight are
    /// drawn with the real geometry, and if the web never sends the real
    /// layout, the grid puts it back itself.
    private func expectRestore() {
        ignoresPreviews = true
        scheduleRestore()
    }

    /// Animate a dragged pane back into `slot`.
    private func returnPane(_ view: GridPaneView, to slot: CGRect) {
        view.targetFrame = slot
        glide(view, to: slot)
        setDividersDimmed(false, animated: true)
        hideSlotCover(animated: true)
    }

    /// Move `view` from what is on screen to `target` over `duration` with
    /// the settle curve, refitting its terminal once: before a grow, on
    /// landing after a shrink. A later glide or snapshot takes over from
    /// wherever it is.
    func glide(_ view: GridPaneView, to target: CGRect, duration: Double = GridView.settleDuration) {
        let now = CACurrentMediaTime()
        let current = view.flight?.frame(at: now) ?? view.frame
        if view.flight != nil {
            cancelFrameAnimations(view)
            place(view, current, animated: false)
            view.layoutContents(size: current.size, animated: false)
        }
        guard current != target else {
            view.flight = nil
            settleTerminal(view)
            return
        }
        flightCounter += 1
        let id = flightCounter
        let easing = GridAnimation.defaultEasing
        view.flight = PaneFlight(
            id: id, from: current, to: target, start: now, duration: duration, curve: CubicBezier(easing))
        if let terminal = fittableTerminal(of: view) {
            let from = view.bodySize(for: current.size)
            let to = view.bodySize(for: target.size)
            if to.width >= from.width, to.height >= from.height, terminal.view.frame.size != to {
                terminal.fit(to: to)
            }
        }
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = duration
            context.timingFunction = motionEase
            place(view, target, animated: true)
            view.layoutContents(size: target.size, animated: true)
        }, completionHandler: { [weak self, weak view] in
            MainActor.assumeIsolated {
                guard let self, let view, view.flight?.id == id else { return }
                view.flight = nil
                self.settleTerminal(view)
            }
        })
    }

    /// Fit the pane's terminal to its body if it is not already.
    func settleTerminal(_ view: GridPaneView) {
        guard let terminal = fittableTerminal(of: view) else { return }
        let body = view.bodySize(for: view.frame.size)
        if terminal.view.frame.size != body { terminal.fit(to: body) }
    }

    // MARK: - Tab drag

    private func beginTabDrag(_ view: GridPaneView, tab: String, model: GridPane, start: CGPoint) {
        guard let snapshot, let tabView = view.headerView.tabView(tab),
              let index = model.tabs.firstIndex(where: { $0.id == tab })
        else { return }
        let palette = GridPalette(snapshot.theme)
        let focused = snapshot.effectiveFocused == view.paneId
        let ghost = TabGhostView(
            tab: tabView, fill: focused ? palette.headerFocused : palette.header, palette: palette)
        let frame = convert(tabView.bounds, from: tabView)
        ghost.frame = CGRect(origin: snapped(frame.origin), size: frame.size)
        addSubview(ghost)
        tabGhost?.removeFromSuperview()
        tabGhost = ghost
        drag = GridDrag(
            kind: .tab(tab), pane: view.paneId, start: start, origin: ghost.frame,
            tabIndex: index, tabMode: .reorder(index: index)
        )
        view.headerView.setStripDrag(.reorder(tab, gap: index), animated: false)
        restackNow()
        NSCursor.closedHand.set()
    }

    /// Lay the strips out for where the tab would go: a gap in its own strip,
    /// or its slot closed there and a gap in the target strip.
    private func applyTabMode(_ mode: TabDropMode?, tab: String, source: String) {
        var strips: [String: TabStripDrag] = [:]
        switch mode {
        case let .reorder(index)?:
            strips[source] = .reorder(tab, gap: index)
        case let .insert(pane, index)?:
            strips[source] = .away(tab)
            strips[pane] = .insert(at: index)
        case .detach?, nil:
            strips[source] = .away(tab)
        }
        let views = panes
        NSAnimationContext.runAnimationGroup { context in
            context.duration = GridView.settleDuration
            context.timingFunction = motionEase
            for (id, view) in views {
                view.headerView.setStripDrag(strips[id], animated: true)
            }
        }
        showDragAnchors()
        updateShrink()
    }

    /// A tab drag that previewed ends without a detach: the web drops the
    /// preview, and the stand-in goes.
    private func endTabPreview(_ drag: GridDrag) {
        hideAnchors(animated: true)
        hideLanding(animated: true)
        guard drag.hoverSent else { return }
        emit(.dragEnd(committed: false))
        expectRestore()
    }

    private func tabDropped(_ tab: String, landed: Bool) {
        hideAnchors(animated: true)
        if !landed { hideLanding(animated: true) }
        schedulePendingDrop(.tab(id: tab, landed: landed))
    }

    /// The pane frame a detached tab lands in, grid coordinates: the
    /// preview's `landing`, else derived from the real layout.
    private func landingFrame(_ target: DropTarget, preview: GridSnapshot) -> CGRect? {
        var rect = preview.drag?.landing
        if rect == nil, let real = realSnapshot {
            let paneRect = target.pane.flatMap { id in real.panes.first { $0.id == id }?.rect }
            rect = DropZones.landingRect(for: target, paneRect: paneRect, rootSplit: DropZones.rootSplit(real.dividers))
        }
        return rect.map { gridFrame($0, gap: preview.gap) }
    }

    /// Show (or move) the stand-in for a detached tab's pane at its landing:
    /// the pane frame with the tab in its header and the harness icon as its
    /// body (`.pane-drag-body`), popping in where the pane will appear. The
    /// floating tab fades out meanwhile.
    private func showLanding(tab: String) {
        guard let drag, let snap = snapshot, let target = drag.announced, let source = panes[drag.pane],
              var tabModel = source.model.tabs.first(where: { $0.id == tab }),
              let frame = landingFrame(target, preview: snap)
        else { return }
        // A stand-in: no terminal is moved into it.
        tabModel.nativeBody = false
        let model = GridPane(
            id: "landing:\(tab)", rect: LayoutRect(x: 0, y: 0, w: 0, h: 0), kind: source.model.kind,
            activeTabId: tab, tabs: [tabModel])
        let palette = GridPalette(snap.theme)
        let font = GridFonts.font(family: palette.chromeFontFamily, size: palette.chromeFontSize)
        let emptyFont = GridFonts.font(family: palette.chromeFontFamily, size: 12)
        let chrome = PaneChrome(focused: false, anyFocused: false, maximized: false, dragActive: true)
        if let view = landingView {
            view.configure(model: model, chrome: chrome, palette: palette, font: font, emptyFont: emptyFont)
            if view.targetFrame != frame {
                view.targetFrame = frame
                glide(view, to: frame)
            }
        } else {
            let view = GridPaneView(model: model)
            view.alphaValue = 0
            addSubview(view)
            landingView = view
            view.configure(model: model, chrome: chrome, palette: palette, font: font, emptyFont: emptyFont)
            place(view, frame, animated: false)
            view.layoutContents(size: frame.size, animated: false)
            view.targetFrame = frame
            view.setMock(true)
            view.setSnapped(true, animated: false, pop: true)
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0.12
                context.timingFunction = motionEase
                view.animator().alphaValue = 1
                tabGhost?.animator().alphaValue = 0
            }
        }
        restackNow()
    }

    /// Remove the stand-in of a detached tab, and show the floating tab again.
    func hideLanding(animated: Bool) {
        let ghost = tabGhost
        guard let view = landingView else {
            ghost?.alphaValue = 1
            return
        }
        landingView = nil
        guard animated else {
            view.removeFromSuperview()
            ghost?.alphaValue = 1
            return
        }
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = 0.12
            view.animator().alphaValue = 0
            ghost?.animator().alphaValue = 1
        }, completionHandler: {
            MainActor.assumeIsolated { view.removeFromSuperview() }
        })
    }

    /// Before a snapshot answering a tab drop is laid out: the strip that
    /// now holds the tab keeps its slot empty for the floating tab, every
    /// other strip goes back to plain. The strips already showed the result
    /// while dragging, so the tabs stay where they are.
    func prepareTabLanding(_ snap: GridSnapshot, tab: String) {
        let landing = snap.panes.first { snap.isShown($0) && $0.tabs.contains { $0.id == tab } }?.id
        for (id, view) in panes {
            view.headerView.setStripDrag(id == landing ? .reorder(tab, gap: nil) : nil, animated: false, layout: false)
        }
    }

    /// Fly the floating tab to wherever its tab is now (back home on a
    /// cancel, its new slot after a move) and open the strips back up; if no
    /// strip shows it (it became a pane of its own), it fades out.
    func settleTabGhost(tab: String) {
        let ghost = tabGhost
        tabGhost = nil
        var landing: (pane: GridPaneView, tab: TabView)?
        if ghost != nil {
            for view in panes.values where view.shown && !view.isHidden {
                if let tabView = view.headerView.tabView(tab) {
                    landing = (view, tabView)
                    break
                }
            }
        }
        let views = panes
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = GridView.settleDuration
            context.timingFunction = motionEase
            for view in views.values {
                // The landing slot stays empty until the floating tab is in it.
                let strip: TabStripDrag? = landing?.pane === view ? .reorder(tab, gap: nil) : nil
                view.headerView.setStripDrag(strip, animated: true)
            }
            guard let ghost else { return }
            if let landing {
                ghost.animator().alphaValue = 1
                ghost.animator().frame = self.convert(landing.tab.bounds, from: landing.tab)
            } else {
                ghost.animator().alphaValue = 0
            }
        }, completionHandler: { [weak self] in
            MainActor.assumeIsolated {
                ghost?.removeFromSuperview()
                guard let self, let header = landing?.pane.headerView,
                      header.stripDrag == .reorder(tab, gap: nil), self.drag == nil
                else { return }
                header.setStripDrag(nil, animated: false)
            }
        })
    }

    // MARK: - Settling a drop

    private func schedulePendingDrop(_ kind: PendingDrop.Kind) {
        pendingDrop?.fallback.cancel()
        let work = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { self?.resolvePendingDrop(bySnapshot: false) }
        }
        pendingDrop = PendingDrop(kind: kind, fallback: work)
        DispatchQueue.main.asyncAfter(deadline: .now() + GridView.answerTimeout, execute: work)
    }

    /// Finish a drop: after the snapshot that answers it (which has already
    /// moved the panes), or without one (the drop changed nothing, so it is
    /// undone, and a preview still showing goes too).
    func resolvePendingDrop(bySnapshot: Bool) {
        guard let pending = pendingDrop else { return }
        pendingDrop = nil
        pending.fallback.cancel()
        switch pending.kind {
        case let .pane(id, slot):
            if let view = panes[id], view.mock {
                // (`apply` takes the card off before it moves the pane; this
                // is for a drop undone without an answer: the terminal goes
                // back where it came from at the size it has.)
                view.setMock(false)
                refreshTerminalDisplay()
                if bySnapshot, view.flight == nil { settleTerminal(view) }
            }
            if !bySnapshot {
                restoreIfPreviewing()
                if let view = panes[id], view.shown, !view.isHidden, view.targetFrame != slot {
                    returnPane(view, to: slot)
                    return
                }
            }
        case let .tab(id, landed):
            if landed, bySnapshot {
                // Its pane appeared where the stand-in was: swap them, nothing moves.
                tabGhost?.removeFromSuperview()
                tabGhost = nil
                landingView?.removeFromSuperview()
                landingView = nil
                for view in panes.values { view.headerView.setStripDrag(nil, animated: false) }
            } else {
                hideLanding(animated: true)
                if !bySnapshot { restoreIfPreviewing() }
                settleTabGhost(tab: id)
            }
        }
        setDividersDimmed(false, animated: true)
        hideSlotCover(animated: true)
    }

    /// The pane that shows a tab dropped onto a landing while snapped: it
    /// appears in place of the stand-in, without fading in.
    func landedTabPane(in snap: GridSnapshot) -> String? {
        guard case let .tab(tab, true)? = pendingDrop?.kind else { return nil }
        return snap.panes.first { snap.isShown($0) && $0.tabs.contains { $0.id == tab } }?.id
    }

    /// The pane whose drop the snapshot being applied answers, with its mock
    /// card taken off (its terminal is refitted by `apply`).
    func droppedPaneToUnmock() -> GridPaneView? {
        guard case let .pane(id, _)? = pendingDrop?.kind, let view = panes[id], view.mock else { return nil }
        view.setMock(false)
        return view
    }

    // MARK: - Drag chrome

    /// Whether the web's `.dnd-active` look is on: a pane is dragged, or a
    /// tab is off the strips (on the web it has become a pane drag by then).
    var dndActive: Bool {
        guard let drag else { return false }
        switch drag.tabMode {
        case .reorder?, .insert?: return false
        default: return true
        }
    }

    /// While `dndActive`, every drawn pane but the dragged one shrinks to
    /// 96.5 % with a quiet ring (`.dnd-active .leaf-frame`), and grows back
    /// when it ends; both over 220 ms. The web is told (`drag-active`) so its
    /// surfaces under web bodies shrink with their frames.
    func updateShrink() {
        let active = dndActive
        let source = draggedPaneId
        for (id, view) in panes {
            let drawn = view.shown && !view.isHidden
            view.setShrunk(active && drawn && id != source, animated: drawn && view.placed)
        }
        if active, announcedLook == nil, let drag {
            let look = (kind: drag.hoverKind, source: drag.pane, tab: drag.tabId)
            announcedLook = look
            emit(.dragActive(active: true, kind: look.kind, source: look.source, tab: look.tab))
        } else if !active, let look = announcedLook {
            announcedLook = nil
            emit(.dragActive(active: false, kind: look.kind, source: look.source, tab: look.tab))
        }
    }

    /// Grip pills on every seam and outer edge (`<DropZoneGuides>`), while
    /// the drag has no landing engaged (the web hides them once one arms).
    private func showDragAnchors() {
        guard let drag, drag.announced == nil || drag.refused else {
            hideAnchors(animated: true)
            return
        }
        switch drag.tabMode {
        case .reorder?, .insert?:
            hideAnchors(animated: true)
        default:
            showAnchors()
        }
    }

    /// Grip pills on every seam and outer edge of the real layout.
    func showAnchors() {
        guard let real = realSnapshot ?? snapshot, real.dropTargets, real.effectiveMaximized == nil else {
            hideAnchors(animated: false)
            return
        }
        let anchors = DropAnchors.compute(dividers: real.dividers, gridSize: bounds.size)
        let frames = anchors.map { GridGeometry.flip($0.rect, height: bounds.height) }
        // Unchanged: leave them (and their reveal) alone.
        if frames == anchorViews.map(\.frame) { return }
        hideAnchors(animated: false)
        let palette = GridPalette(real.theme)
        for (anchor, frame) in zip(anchors, frames) {
            let view = DropAnchorView(frame: frame)
            addSubview(view)
            // After joining the hierarchy, so its shadow knows which way is down.
            view.configure(anchor: anchor, palette: palette)
            view.reveal()
            anchorViews.append(view)
        }
        restackNow()
    }

    func hideAnchors(animated: Bool) {
        let views = anchorViews
        anchorViews = []
        guard animated, !views.isEmpty else {
            for view in views { view.removeFromSuperview() }
            return
        }
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = 0.12
            for view in views { view.animator().alphaValue = 0 }
        }, completionHandler: {
            MainActor.assumeIsolated {
                for view in views { view.removeFromSuperview() }
            }
        })
    }

    /// The canvas over a dragged pane's empty slot, so what the webview has
    /// under the pane (its idle terminal) does not show while it is away.
    /// Gone while the pane sits in a preview (other panes fill the slot).
    private func showSlotCover(_ slot: CGRect, animated: Bool = false) {
        guard let snapshot else { return }
        let palette = GridPalette(snapshot.theme)
        let cover = slotCover ?? {
            let created = PassiveView(frame: .zero)
            created.zRank = -2
            created.isHidden = true
            addSubview(created)
            slotCover = created
            return created
        }()
        let showing = !cover.isHidden && cover.alphaValue >= 1
        cover.layer?.backgroundColor = palette.canvas.cgColor
        cover.layer?.cornerRadius = palette.radius
        cover.frame = slot
        if animated, !showing {
            if cover.isHidden {
                cover.alphaValue = 0
                cover.isHidden = false
            }
            NSAnimationContext.runAnimationGroup { context in
                context.duration = GridView.settleDuration
                cover.animator().alphaValue = 1
            }
        } else if !showing {
            cover.layer?.removeAllAnimations()
            cover.isHidden = false
            cover.alphaValue = 1
        }
        restackNow()
    }

    private func hideSlotCover(animated: Bool) {
        guard let cover = slotCover, !cover.isHidden else { return }
        guard animated else {
            cover.isHidden = true
            return
        }
        NSAnimationContext.runAnimationGroup({ context in
            context.duration = GridView.settleDuration
            cover.animator().alphaValue = 0
        }, completionHandler: { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.drag == nil, self.pendingDrop == nil else { return }
                self.slotCover?.isHidden = true
            }
        })
    }

    /// Dividers step aside while a pane is dragged: their grip sits where
    /// the drop handles do (`.dnd-active .pane-divider`).
    private func setDividersDimmed(_ dimmed: Bool, animated: Bool) {
        guard dimmed != dividersDimmed else { return }
        dividersDimmed = dimmed
        let target: CGFloat = dimmed ? 0 : 1
        let views = dividers.values.filter(\.shown)
        guard animated else {
            for view in views { view.alphaValue = target }
            return
        }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.15
            for view in views { view.animator().alphaValue = target }
        }
    }

    // MARK: - Rename

    /// A tab label is being edited in place.
    var isRenaming: Bool {
        panes.values.contains { $0.headerView.renamingTab != nil }
    }

    /// After a rename, the keyboard goes back to the pane's terminal, or to
    /// the webview for a web body.
    func restoreKeyboard(to pane: GridPaneView?) {
        guard let pane else { return }
        if let terminal = activeTerminal(of: pane), terminal.isDisplayed {
            window?.makeFirstResponder(terminal.view)
        } else {
            window?.makeFirstResponder(webView())
        }
    }
}
