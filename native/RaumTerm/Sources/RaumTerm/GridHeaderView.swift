import AppKit

/// What a header needs to know besides its pane's model.
struct HeaderState: Equatable {
    /// The pane is the focused one: its header inverts (`.pane-selected`).
    var focused: Bool
    var maximized: Bool
    /// The pane is review-linked and not focused: the header takes the
    /// quiet linked tint (`.pane-review-linked .pane-drag-handle`).
    var reviewTint = false
}

/// Callbacks from a pane's header, wired by the grid to grid events.
@MainActor
struct HeaderActions {
    var selectTab: (String) -> Void = { _ in }
    var closeTab: (String) -> Void = { _ in }
    var newTab: () -> Void = {}
    var minimize: () -> Void = {}
    var toggleMaximize: () -> Void = {}
    var close: () -> Void = {}
    /// The review button (contract 5).
    var review: () -> Void = {}
    /// (tab id or nil, event) — right click on the header or a tab.
    var contextMenu: (String?, NSEvent) -> Void = { _, _ in }
    /// (tab id or nil for the header's empty area, event) — a left press that
    /// may become a drag.
    var press: (String?, NSEvent) -> Void = { _, _ in }
    var drag: (NSEvent) -> Void = { _ in }
    /// The press ended; true when it was a drag (then a tab is not selected).
    var release: (NSEvent) -> Bool = { _ in false }
    /// (tab id, label) — an in-place rename committed.
    var renameTab: (String, String) -> Void = { _, _ in }
    /// The rename field closed (committed or cancelled).
    var renameEnded: () -> Void = {}
}

/// One tab of the strip (`tab-item.tsx`).
@MainActor
final class TabView: GridBaseView {
    let tabId: String
    private let icon = KindIconView(frame: .zero)
    private let label = LabelView(frame: .zero)
    private let closeButton = GlyphButton(glyph: .close, cornerRadius: 4)
    private var colors = TabColors(background: .clear, hoverBackground: .clear, text: .white, hoverText: .white)
    private var kind = ""
    private var showsClose = false
    private var hovered = false
    private var pressed = false
    private var lastState: AgentState?
    /// What the last `configure` was given, so the tab can copy itself.
    private var config: (tab: GridTab, kind: String, isActive: Bool, focusedHeader: Bool, palette: GridPalette, font: NSFont)?
    private var renamable = false
    private(set) var renameEditor: RenameEditor?
    /// A copy floating with a tab drag: no hover, no tooltip.
    private var isGhost = false
    var onSelect: () -> Void = {}
    var onClose: () -> Void = {}
    var onContextMenu: (NSEvent) -> Void = { _ in }
    var onPress: (NSEvent) -> Void = { _ in }
    var onDrag: (NSEvent) -> Void = { _ in }
    var onRelease: (NSEvent) -> Bool = { _ in false }
    var onRename: (String) -> Void = { _ in }
    var onRenameEnd: () -> Void = {}

    init(tabId: String) {
        self.tabId = tabId
        super.init(frame: .zero)
        layer?.cornerRadius = 6 // rounded-md
        closeButton.alphaValue = 0
        closeButton.onPress = { [weak self] in self?.onClose() }
        closeButton.transitionDuration = 0.15
        addSubview(icon)
        addSubview(label)
        addSubview(closeButton)
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self
        ))
    }

    func configure(
        tab: GridTab,
        kind: String,
        isActive: Bool,
        showsClose: Bool,
        focusedHeader: Bool,
        palette: GridPalette,
        font: NSFont
    ) {
        colors = TabColors.resolve(
            palette, isActive: isActive, state: tab.agentState, unread: tab.unread,
            focusedHeader: focusedHeader
        )
        config = (tab, kind, isActive, focusedHeader, palette, font)
        self.kind = kind
        self.showsClose = showsClose
        renamable = tab.renamable
        if !isGhost { toolTip = tab.tooltip }
        label.text = tab.label
        label.font = font
        label.kern = font.pointSize * 0.025
        closeButton.isHidden = !showsClose || renameEditor != nil
        label.isHidden = renameEditor != nil
        closeButton.colors = ButtonColors(
            glyph: colors.text,
            hoverGlyph: focusedHeader ? colors.hoverText : palette.headerText,
            hoverBackground: focusedHeader ? palette.tabHoverFocused : palette.tabIdle
        )
        icon.isHidden = !GridGlyphs.hasKindIcon(kind)
        icon.setPulsing(tab.agentState == .working || tab.agentState == .waiting)

        // The web wiggles a tab when its harness starts waiting, or finishes
        // a turn it was working on.
        let state = tab.agentState
        if let previous = lastState,
           (state == .waiting && previous != .waiting) || (state == .completed && previous == .working)
        {
            wiggle(self)
        }
        lastState = state
        applyColors(animated: false)
    }

    private func applyColors(animated: Bool) {
        let background = hovered ? colors.hoverBackground : colors.background
        let text = hovered ? colors.hoverText : colors.text
        animateLayer(layer, "backgroundColor", to: background.cgColor,
                     duration: animated ? 0.15 : 0, timing: motionEase)
        label.color = text
        icon.image = GridGlyphs.kindIcon(kind, color: text)
    }

    func layoutContents(size: CGSize, animated: Bool) {
        let layout = TabLayout.compute(
            size: size, hasIcon: !icon.isHidden, showsClose: showsClose)
        if let rect = layout.icon { place(icon, rect, animated: animated) }
        place(label, layout.label, animated: animated)
        if let rect = layout.close { place(closeButton, rect, animated: animated) }
        if let editor = renameEditor {
            place(editor, renameRect(size: size, layout: layout), animated: animated)
        }
    }

    /// The rename field: where the label starts, `w-28 h-4`, centered.
    private func renameRect(size: CGSize, layout: TabLayout) -> CGRect {
        let width = min(RenameEditor.width, max(0, size.width - layout.label.minX - TabLayout.padding))
        let height = min(RenameEditor.height, size.height)
        return CGRect(x: layout.label.minX, y: (size.height - height) / 2, width: width, height: height)
    }

    /// A copy of this tab as it looks now, for the floating tab of a drag.
    func makeGhostCopy() -> TabView? {
        guard let config else { return nil }
        let copy = TabView(tabId: tabId)
        copy.isGhost = true
        for area in copy.trackingAreas { copy.removeTrackingArea(area) }
        copy.configure(
            tab: config.tab, kind: config.kind, isActive: config.isActive, showsClose: false,
            focusedHeader: config.focusedHeader, palette: config.palette, font: config.font
        )
        copy.frame = CGRect(origin: .zero, size: bounds.size)
        copy.layoutContents(size: bounds.size, animated: false)
        return copy
    }

    // MARK: Rename

    var isRenaming: Bool { renameEditor != nil }

    /// Replace the label with a text field holding it, focused and selected.
    func beginRename() {
        guard renameEditor == nil, let config, window != nil else { return }
        let editor = RenameEditor(text: config.tab.label, font: config.font, palette: config.palette)
        editor.onCommit = { [weak self] text in self?.endRename(commit: text) }
        editor.onCancel = { [weak self] in self?.endRename(commit: nil) }
        renameEditor = editor
        addSubview(editor)
        label.isHidden = true
        closeButton.isHidden = true
        let layout = TabLayout.compute(size: bounds.size, hasIcon: !icon.isHidden, showsClose: showsClose)
        place(editor, renameRect(size: bounds.size, layout: layout), animated: false)
        editor.focus(caret: config.palette.headerText)
    }

    /// Close the field without committing (the tab is going away).
    func cancelRename() {
        renameEditor?.finish(commit: false)
    }

    private func endRename(commit text: String?) {
        guard let editor = renameEditor else { return }
        renameEditor = nil
        let hadKeyboard = editor.field.currentEditor() != nil
        editor.removeFromSuperview()
        label.isHidden = false
        closeButton.isHidden = !showsClose
        if let text {
            // Whitespace only clears the label, as `setTabLabel` trims.
            onRename(text.trimmingCharacters(in: .whitespacesAndNewlines))
        }
        if hadKeyboard || window?.firstResponder == nil || window?.firstResponder === window {
            onRenameEnd()
        }
    }

    /// Whether a click at `point` (own coordinates) is on the label.
    private func isOnLabel(_ point: CGPoint) -> Bool {
        let layout = TabLayout.compute(size: bounds.size, hasIcon: !icon.isHidden, showsClose: showsClose)
        return layout.label.width > 0
            && point.x >= layout.label.minX && point.x <= layout.label.maxX
            && point.y >= 0 && point.y <= bounds.height
    }

    // MARK: Pointer

    override func mouseEntered(with _: NSEvent) { setHovered(true) }
    override func mouseExited(with _: NSEvent) { setHovered(false) }

    private func setHovered(_ value: Bool) {
        guard !isGhost, value != hovered else { return }
        hovered = value
        applyColors(animated: true)
        // The close button appears on hover only (`group-hover:opacity-100`).
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.15
            closeButton.animator().alphaValue = value ? 1 : 0
        }
    }

    override func mouseDown(with event: NSEvent) {
        if event.clickCount == 2, renamable, renameEditor == nil,
           isOnLabel(convert(event.locationInWindow, from: nil))
        {
            pressed = false
            beginRename()
            return
        }
        guard renameEditor == nil else { return }
        pressed = true
        onPress(event)
    }

    override func mouseDragged(with event: NSEvent) {
        guard pressed else { return }
        onDrag(event)
    }

    override func mouseUp(with event: NSEvent) {
        defer { pressed = false }
        guard pressed else { return }
        if onRelease(event) { return }
        guard bounds.contains(convert(event.locationInWindow, from: nil)) else { return }
        onSelect()
    }

    override func rightMouseDown(with event: NSEvent) { onContextMenu(event) }

    override func hitTest(_ point: NSPoint) -> NSView? {
        let hit = super.hitTest(point)
        // A hidden close button is not clickable (`pointer-events-none`).
        if hit === closeButton, closeButton.alphaValue < 0.5 { return self }
        return hit
    }
}

/// A pane's header strip (`pane-header.tsx`, `.pane-drag-handle`).
@MainActor
final class HeaderView: GridBaseView {
    private let stripClip = GridBaseView(frame: .zero)
    private let stripContent = GridBaseView(frame: .zero)
    private let plusButton = GlyphButton(glyph: .plus, cornerRadius: 6)
    private let dot = PassiveView(frame: .zero)
    let reviewButton = GlyphButton(glyph: .review, cornerRadius: 4)
    private let minimizeButton = GlyphButton(glyph: .minus, cornerRadius: 4)
    private let maximizeButton = GlyphButton(glyph: .maximize, cornerRadius: 4)
    private let closeButton = GlyphButton(glyph: .close, cornerRadius: 4)
    private var tabViews: [TabView] = []
    private var showsDot = false
    private var showsReview = false
    private var scrollOffset: CGFloat = 0
    private var fill: (top: RGBA, bottom: RGBA, line: RGBA) = (.clear, .clear, .clear)
    /// How the strip lays out while a tab is dragged over it.
    private(set) var stripDrag: TabStripDrag?
    /// A left press on the header's empty area is being tracked.
    private var pressed = false
    var actions = HeaderActions()

    override init(frame: NSRect) {
        super.init(frame: frame)
        stripClip.layer?.masksToBounds = true
        if #available(macOS 14.0, *) { stripClip.clipsToBounds = true }
        addSubview(stripClip)
        stripClip.addSubview(stripContent)
        stripContent.addSubview(plusButton)
        plusButton.transitionDuration = 0.15
        dot.layer?.cornerRadius = HeaderLayout.dotSize / 2
        addSubview(dot)
        reviewButton.toolTip = "Review this session"
        reviewButton.isHidden = true
        addSubview(reviewButton)
        addSubview(minimizeButton)
        addSubview(maximizeButton)
        addSubview(closeButton)
        plusButton.onPress = { [weak self] in self?.actions.newTab() }
        minimizeButton.onPress = { [weak self] in self?.actions.minimize() }
        maximizeButton.onPress = { [weak self] in self?.actions.toggleMaximize() }
        closeButton.onPress = { [weak self] in self?.actions.close() }
        reviewButton.onPress = { [weak self] in self?.actions.review() }
    }

    func configure(pane: GridPane, state: HeaderState, palette: GridPalette, font: NSFont) {
        // Tabs, in snapshot order; views are kept per tab id.
        var byId = Dictionary(uniqueKeysWithValues: tabViews.map { ($0.tabId, $0) })
        var ordered: [TabView] = []
        for tab in pane.tabs {
            let view = byId.removeValue(forKey: tab.id) ?? makeTabView(tab.id)
            ordered.append(view)
        }
        for stale in byId.values {
            stale.cancelRename()
            stale.removeFromSuperview()
        }
        tabViews = ordered
        let activeId = pane.activeTab?.id
        for (view, tab) in zip(tabViews, pane.tabs) {
            view.configure(
                tab: tab, kind: pane.kind, isActive: tab.id == activeId,
                showsClose: pane.tabs.count > 1, focusedHeader: state.focused,
                palette: palette, font: font
            )
        }

        showsDot = pane.tabs.contains {
            $0.id != activeId && $0.agentState == .completed && $0.unread
        }
        dot.isHidden = !showsDot
        dot.layer?.backgroundColor = palette.stateCompleted.cgColor
        showsReview = pane.reviewable
        reviewButton.isHidden = !showsReview
        reviewButton.colors = .resolve(palette, danger: false, focusedHeader: state.focused)

        plusButton.colors = .resolve(palette, danger: false, focusedHeader: state.focused)
        minimizeButton.colors = .resolve(palette, danger: false, focusedHeader: state.focused)
        maximizeButton.colors = .resolve(palette, danger: false, focusedHeader: state.focused)
        maximizeButton.glyph = state.maximized ? .restore : .maximize
        closeButton.colors = .resolve(palette, danger: true, focusedHeader: state.focused)

        let newFill = if state.focused {
            (top: palette.headerFocused, bottom: palette.headerFocused, line: palette.headerBorderFocused)
        } else if state.reviewTint {
            (top: palette.headerReviewLinked, bottom: palette.headerReviewLinked, line: palette.headerBorder)
        } else {
            (top: palette.headerSheenTop, bottom: palette.header, line: palette.headerBorder)
        }
        if newFill != fill {
            if placed, let layer {
                // `.pane-drag-handle` transitions its background over 180 ms.
                let fade = CATransition()
                fade.type = .fade
                fade.duration = 0.18
                fade.timingFunction = CAMediaTimingFunction(name: .easeOut)
                layer.add(fade, forKey: "raum.fill")
            }
            fill = newFill
            needsDisplay = true
        }
    }

    private func makeTabView(_ id: String) -> TabView {
        let view = TabView(tabId: id)
        view.onSelect = { [weak self] in self?.actions.selectTab(id) }
        view.onClose = { [weak self] in self?.actions.closeTab(id) }
        view.onContextMenu = { [weak self] event in self?.actions.contextMenu(id, event) }
        view.onPress = { [weak self] event in self?.actions.press(id, event) }
        view.onDrag = { [weak self] event in self?.actions.drag(event) }
        view.onRelease = { [weak self] event in self?.actions.release(event) ?? false }
        view.onRename = { [weak self] label in self?.actions.renameTab(id, label) }
        view.onRenameEnd = { [weak self] in self?.actions.renameEnded() }
        stripContent.addSubview(view, positioned: .below, relativeTo: plusButton)
        return view
    }

    /// The tab view of `id`, if the strip has it.
    func tabView(_ id: String) -> TabView? {
        tabViews.first { $0.tabId == id }
    }

    /// The tab being renamed, if any.
    var renamingTab: TabView? {
        tabViews.first(where: \.isRenaming)
    }

    private var slotPlan: (count: Int, slots: [Int?], draggedSlot: Int?) {
        TabDragLayout.slots(tabs: tabViews.map(\.tabId), drag: stripDrag)
    }

    private func headerLayout(size: CGSize, tabCount: Int? = nil) -> HeaderLayout {
        HeaderLayout.compute(
            size: size, tabCount: tabCount ?? slotPlan.count, showsDot: showsDot, showsReview: showsReview
        )
        .snapped(scale: window?.backingScaleFactor ?? 2)
    }

    /// Frames of a strip of `count` tab slots, in header coordinates (the
    /// strip's scroll applied): where a dragged tab would land. `size` is
    /// the header's (default: its current size).
    func slotFrames(count: Int, size: CGSize? = nil) -> [CGRect] {
        let layout = headerLayout(size: size ?? bounds.size, tabCount: count)
        return layout.tabs.map { $0.offsetBy(dx: layout.strip.minX - scrollOffset, dy: layout.strip.minY) }
    }

    /// Lay the strip out for a tab drag over it (nil: as the snapshot says).
    /// Without `layout`, only the state changes; the next layout uses it.
    func setStripDrag(_ drag: TabStripDrag?, animated: Bool, layout: Bool = true) {
        guard drag != stripDrag else { return }
        stripDrag = drag
        guard layout, placed else { return }
        layoutContents(size: bounds.size, animated: animated)
    }

    func layoutContents(size: CGSize, animated: Bool) {
        let plan = slotPlan
        let layout = headerLayout(size: size, tabCount: plan.count)
        place(stripClip, layout.strip, animated: animated)
        scrollOffset = min(max(0, scrollOffset), max(0, layout.contentWidth - layout.strip.width))
        place(stripContent, CGRect(
            x: -scrollOffset, y: 0,
            width: max(layout.contentWidth, layout.strip.width), height: layout.strip.height
        ), animated: animated)
        for (view, slot) in zip(tabViews, plan.slots) {
            guard let slot, slot < layout.tabs.count else {
                // The dragged tab is not drawn. In its own strip it waits in
                // the open slot; dragged away it stays where it was.
                view.alphaValue = 0
                if let open = plan.draggedSlot, open < layout.tabs.count {
                    place(view, layout.tabs[open], animated: false)
                    view.layoutContents(size: layout.tabs[open].size, animated: false)
                } else if !view.placed, let rect = layout.tabs.first {
                    place(view, rect, animated: false)
                    view.layoutContents(size: rect.size, animated: false)
                }
                continue
            }
            let rect = layout.tabs[slot]
            view.alphaValue = 1
            place(view, rect, animated: animated)
            // Children of a new tab have never been placed and land directly.
            view.layoutContents(size: rect.size, animated: animated)
        }
        place(plusButton, layout.plus, animated: animated)
        if let rect = layout.dot { place(dot, rect, animated: animated) }
        if let rect = layout.review { place(reviewButton, rect, animated: animated) }
        place(minimizeButton, layout.minimize, animated: animated)
        place(maximizeButton, layout.maximize, animated: animated)
        place(closeButton, layout.close, animated: animated)
    }

    override func setFrameSize(_ newSize: NSSize) {
        if newSize != frame.size { needsDisplay = true }
        super.setFrameSize(newSize)
    }

    override func draw(_: NSRect) {
        let lineY = bounds.height - 1
        if let gradient = NSGradient(
            starting: NSColor(cgColor: fill.top.cgColor) ?? .clear,
            ending: NSColor(cgColor: fill.bottom.cgColor) ?? .clear
        ) {
            // Flipped: from the top edge (y 0) down to the hairline.
            gradient.draw(from: .zero, to: CGPoint(x: 0, y: lineY), options: [.drawsBeforeStartingLocation, .drawsAfterEndingLocation])
        }
        (NSColor(cgColor: fill.line.cgColor) ?? .clear).setFill()
        CGRect(x: 0, y: lineY, width: bounds.width, height: 1).fill()
    }

    override func scrollWheel(with event: NSEvent) {
        // Overflowing tabs scroll sideways (`overflow-x-auto`, no scrollbar).
        let layout = headerLayout(size: bounds.size)
        let overflow = layout.contentWidth - layout.strip.width
        guard overflow > 0 else {
            super.scrollWheel(with: event)
            return
        }
        let delta = abs(event.scrollingDeltaX) > abs(event.scrollingDeltaY)
            ? event.scrollingDeltaX : event.scrollingDeltaY
        let step = event.hasPreciseScrollingDeltas ? delta : delta * 10
        scrollOffset = min(max(0, scrollOffset - step), overflow)
        stripContent.setFrameOrigin(CGPoint(x: -scrollOffset, y: 0))
    }

    override func rightMouseDown(with event: NSEvent) { actions.contextMenu(nil, event) }

    override func menu(for _: NSEvent) -> NSMenu? { nil }

    // A press on the empty area (strip background included: its views pass
    // the event up the responder chain) may start a pane drag.
    override func mouseDown(with event: NSEvent) {
        pressed = true
        actions.press(nil, event)
    }

    override func mouseDragged(with event: NSEvent) {
        guard pressed else { return }
        actions.drag(event)
    }

    override func mouseUp(with event: NSEvent) {
        guard pressed else { return }
        pressed = false
        _ = actions.release(event)
    }
}
