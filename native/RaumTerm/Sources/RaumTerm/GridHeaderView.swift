import AppKit

/// What a header needs to know besides its pane's model.
struct HeaderState: Equatable {
    /// The pane is the focused one: its window controls show at full
    /// strength. The header itself
    /// never changes colour on focus.
    var focused: Bool
    var maximized: Bool
    /// The pane is review-linked: the header takes the quiet linked tint
    /// (3 % foreground).
    var reviewTint = false
    /// …stronger while a linked pane is hovered (7 %).
    var reviewHover = false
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
    /// The link button: copy the session reference.
    var reference: () -> Void = {}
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
    /// The pointer entered (true) or left (false) the header.
    var hover: (Bool) -> Void = { _ in }
}

/// One tab of the strip: the harness logo (monochrome, in
/// the tab's text tone), the label, the working dots while the harness
/// works, and a close button on hover. A pane's only tab is a plain title
/// on the sheet; with more tabs each is a chip.
@MainActor
final class TabView: GridBaseView {
    let tabId: String
    private let icon = KindIconView(frame: .zero)
    private let label = LabelView(frame: .zero)
    private let dots = WorkingDotsView(frame: .zero)
    private let closeButton = GlyphButton(glyph: .close, cornerRadius: 4)
    private var colors = TabColors(background: .clear, hoverBackground: .clear, text: .white, hoverText: .white)
    private var kind = ""
    private var showsClose = false
    private var working = false
    private var hovered = false
    private var pressed = false
    private var lastState: AgentState?
    /// What the last `configure` was given, so the tab can copy itself.
    private var config: (tab: GridTab, kind: String, isActive: Bool, solo: Bool, palette: GridPalette, font: NSFont)?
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
        closeButton.name = "Close tab"
        dots.isHidden = true
        dots.setAccessibilityRole(.staticText)
        dots.setAccessibilityLabel("Working")
        setAccessibilityElement(true)
        setAccessibilityRole(.radioButton)
        addSubview(icon)
        addSubview(label)
        addSubview(dots)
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
        solo: Bool,
        palette: GridPalette,
        font: NSFont
    ) {
        colors = TabColors.resolve(
            palette, isActive: isActive, state: tab.agentState, unread: tab.unread, solo: solo)
        config = (tab, kind, isActive, solo, palette, font)
        self.kind = kind
        self.showsClose = showsClose
        renamable = tab.renamable
        if !isGhost { toolTip = tab.tooltip }
        label.text = tab.label
        setAccessibilityLabel(tab.label.isEmpty ? TabView.untitled(kind) : tab.label)
        setAccessibilityValue(NSNumber(value: isActive ? 1 : 0))
        setAccessibilityHelp(tab.tooltip)
        label.font = font
        closeButton.isHidden = !showsClose || renameEditor != nil
        label.isHidden = renameEditor != nil
        // `hover:bg-hover hover:text-foreground`.
        closeButton.colors = ButtonColors(glyph: colors.text, hoverGlyph: palette.headerText, hoverBackground: palette.tabIdle)
        icon.isHidden = !GridGlyphs.hasKindIcon(kind)
        icon.viewBox = GridGlyphs.viewBox(kind)
        // Two cues that cannot be confused: waiting pulses the logo,
        // working rolls the dots after the label.
        icon.setPulsing(tab.agentState == .waiting)
        working = tab.agentState == .working
        dots.isHidden = !working || renameEditor != nil
        dots.setAccessibilityElement(!dots.isHidden)

        // A tab wiggles when its harness starts waiting, or finishes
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
        dots.color = text
        icon.image = GridGlyphs.kindIcon(kind, color: text, monochrome: true)
    }

    /// The width the tab asks for when it hugs its content (a pane's only
    /// tab), the rename field included while it is open.
    var contentWidth: CGFloat {
        TabLayout.contentWidth(
            labelWidth: renameEditor != nil ? RenameEditor.width : label.textWidth,
            hasIcon: !icon.isHidden, showsClose: showsClose && renameEditor == nil,
            working: working && renameEditor == nil
        )
    }

    func layoutContents(size: CGSize, animated: Bool) {
        let layout = TabLayout.compute(
            size: size, hasIcon: !icon.isHidden, showsClose: showsClose, working: working && renameEditor == nil)
        if let rect = layout.icon { place(icon, rect, animated: animated) }
        place(label, layout.label, animated: animated)
        if let rect = layout.dots { place(dots, rect, animated: animated) }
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
            solo: config.solo, palette: config.palette, font: config.font
        )
        copy.frame = CGRect(origin: .zero, size: bounds.size)
        copy.layoutContents(size: bounds.size, animated: false)
        return copy
    }

    /// The accessibility name of a tab without a label: its harness.
    static func untitled(_ kind: String) -> String {
        switch TerminalKind(kind) {
        case .claudeCode: "Claude Code"
        case .codex: "Codex"
        case .opencode: "OpenCode"
        case .shell: "Shell"
        case .other: "Tab"
        }
    }

    /// VoiceOver's press selects the tab, as a click does.
    override func accessibilityPerformPress() -> Bool {
        guard !isGhost, renameEditor == nil else { return false }
        onSelect()
        return true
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
        dots.isHidden = true
        dots.setAccessibilityElement(!dots.isHidden)
        onContentWidthChange()
        let layout = TabLayout.compute(size: bounds.size, hasIcon: !icon.isHidden, showsClose: showsClose)
        place(editor, renameRect(size: bounds.size, layout: layout), animated: false)
        editor.focus(caret: config.palette.headerText)
    }

    /// The tab's content width changed (a rename opened or closed): a solo
    /// tab's header lays its strip out again.
    var onContentWidthChange: () -> Void = {}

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
        dots.isHidden = !working
        dots.setAccessibilityElement(!dots.isHidden)
        onContentWidthChange()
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

    /// Hidden under the pointer (a pane covered by a maximize) there is no
    /// `mouseExited`: the hover ends here instead.
    override func viewDidHide() {
        super.viewDidHide()
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.isHiddenOrHasHiddenAncestor else { return }
                self.setHovered(false)
            }
        }
    }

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

/// A pane's header strip: not a title bar. It is the same flat sheet as the body under it (no fill of a
/// different colour, no divider line), with the title or tabs on the left and
/// the window controls on the right. The controls (and the `+`) rest at
/// 45 % and come up when the header is hovered or the pane is focused.
@MainActor
final class HeaderView: GridBaseView {
    private let stripClip = GridBaseView(frame: .zero)
    private let stripContent = GridBaseView(frame: .zero)
    private let plusButton = GlyphButton(glyph: .plus, cornerRadius: 6)
    private let dot = PassiveView(frame: .zero)
    let doppelMark = LabelView(frame: .zero)
    let contextRing = UsageIndicatorView(.ring)
    let usageMeter = UsageIndicatorView(.meter)
    let linkButton = GlyphButton(glyph: .link, cornerRadius: 4)
    let reviewButton = GlyphButton(glyph: .review, cornerRadius: 4)
    private let minimizeButton = GlyphButton(glyph: .minus, cornerRadius: 4)
    private let maximizeButton = GlyphButton(glyph: .maximize, cornerRadius: 4)
    private let closeButton = GlyphButton(glyph: .close, cornerRadius: 4)
    private var tabViews: [TabView] = []
    private var showsDot = false
    private var showsReview = false
    private var showsUsage = false
    /// The tip confirming a copied session reference, and that session.
    private weak var copiedTip: ChromeTipView?
    private var copiedSession: String?
    /// The latest palette (for that tip).
    private var palette: GridPalette?
    /// How long the copied tip shows.
    static var copiedDuration: TimeInterval = 1.5
    /// The copied tip's text, after a clipboard icon.
    static let copiedText = "Session link"
    private var scrollOffset: CGFloat = 0
    private var fill: RGBA = .clear
    private var focused = false
    private(set) var hovered = false
    /// `motion.controls` of the latest palette.
    private var controlsFade = PaneMotion.controlsTiming
    /// How the strip lays out while a tab is dragged over it.
    private(set) var stripDrag: TabStripDrag?
    /// A left press on the header's empty area is being tracked.
    private var pressed = false
    var actions = HeaderActions()

    /// The controls' opacity at rest when the snapshot sends no
    /// `headerControlsOpacity`.
    static let controlsRestingOpacity: CGFloat = 0.45
    private var restingOpacity = HeaderView.controlsRestingOpacity

    override init(frame: NSRect) {
        super.init(frame: frame)
        stripClip.layer?.masksToBounds = true
        stripClip.clipsToBounds = true
        addSubview(stripClip)
        stripClip.addSubview(stripContent)
        stripContent.setAccessibilityElement(true)
        stripContent.setAccessibilityRole(.tabGroup)
        stripContent.setAccessibilityLabel("Tabs")
        stripContent.addSubview(plusButton)
        plusButton.transitionDuration = 0.15
        plusButton.name = "New tab"
        dot.layer?.cornerRadius = HeaderLayout.dotSize / 2
        dot.toolTip = HeaderView.completedDotName
        dot.setAccessibilityRole(.staticText)
        dot.setAccessibilityLabel(HeaderView.completedDotName)
        addSubview(dot)
        doppelMark.isHidden = true
        doppelMark.setAccessibilityRole(.staticText)
        addSubview(doppelMark)
        addSubview(contextRing)
        addSubview(usageMeter)
        linkButton.name = "Copy session reference"
        reviewButton.name = "Review this session"
        minimizeButton.name = "Minimize to dock"
        maximizeButton.name = "Maximize"
        closeButton.name = "Close"
        linkButton.isHidden = true
        reviewButton.isHidden = true
        addSubview(linkButton)
        addSubview(reviewButton)
        addSubview(minimizeButton)
        addSubview(maximizeButton)
        addSubview(closeButton)
        plusButton.onPress = { [weak self] in self?.actions.newTab() }
        minimizeButton.onPress = { [weak self] in self?.actions.minimize() }
        maximizeButton.onPress = { [weak self] in self?.actions.toggleMaximize() }
        closeButton.onPress = { [weak self] in self?.actions.close() }
        reviewButton.onPress = { [weak self] in self?.actions.review() }
        linkButton.onPress = { [weak self] in self?.actions.reference() }
        for control in controls { control.alphaValue = HeaderView.controlsRestingOpacity }
        addTrackingArea(NSTrackingArea(
            rect: .zero,
            options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self
        ))
    }

    /// The window controls: the `+` and the right cluster, usage readouts included.
    private var controls: [NSView] {
        [plusButton, dot, contextRing, usageMeter, linkButton, reviewButton, minimizeButton, maximizeButton,
         closeButton]
    }

    /// The hidden-completion dot's tooltip and accessibility label.
    static let completedDotName = "Completed harness in this pane"

    /// `session`'s reference is on the clipboard: a tip flashes under the
    /// link button, a clipboard icon and "Session link", for
    /// `copiedDuration`. A copy meanwhile starts it over; the button going
    /// away or another tab becoming active ends it. Nothing while the button
    /// is hidden.
    func showReferenceCopied(session: String) {
        guard showsReview, let palette else { return }
        copiedSession = session
        copiedTip = ChromeTipView.flash(
            HeaderView.copiedText, icon: .clipboard, for: linkButton, palette: palette,
            duration: HeaderView.copiedDuration
        )
        NSAccessibility.post(
            element: linkButton, notification: .announcementRequested,
            userInfo: [
                .announcement: "Session link copied",
                .priority: NSAccessibilityPriorityLevel.medium.rawValue,
            ]
        )
    }

    /// A spotlight pane's header (contract 9): its active tab's title alone,
    /// no controls.
    private(set) var readOnly = false

    func configure(pane: GridPane, state: HeaderState, palette: GridPalette, font: NSFont) {
        self.palette = palette
        readOnly = pane.spotlight
        // A spotlight pane shows its active tab alone, as a title that
        // cannot be renamed or closed.
        let tabs = pane.spotlight
            ? pane.activeTab.map { tab -> [GridTab] in
                var title = tab
                title.renamable = false
                return [title]
            } ?? []
            : pane.tabs
        // Tabs, in snapshot order; views are kept per tab id.
        var byId = Dictionary(uniqueKeysWithValues: tabViews.map { ($0.tabId, $0) })
        var ordered: [TabView] = []
        for tab in tabs {
            let view = byId.removeValue(forKey: tab.id) ?? makeTabView(tab.id)
            ordered.append(view)
        }
        for stale in byId.values {
            stale.cancelRename()
            stale.removeFromSuperview()
        }
        tabViews = ordered
        let activeId = pane.activeTab?.id
        let solo = tabs.count == 1
        for (view, tab) in zip(tabViews, tabs) {
            view.configure(
                tab: tab, kind: pane.kind, isActive: tab.id == activeId,
                showsClose: tabs.count > 1, solo: solo, palette: palette, font: font
            )
        }

        showsDot = !readOnly && pane.tabs.contains {
            $0.id != activeId && $0.agentState == .completed && $0.unread
        }
        dot.isHidden = !showsDot
        dot.setAccessibilityElement(showsDot)
        dot.layer?.backgroundColor = palette.stateCompleted.cgColor
        let attribution = readOnly ? nil : pane.doppelAttribution
        doppelMark.text = attribution == nil ? "" : "x²"
        doppelMark.font = .monospacedSystemFont(ofSize: 10, weight: .semibold)
        doppelMark.color = palette.headerTextMuted
        doppelMark.toolTip = attribution
        doppelMark.setAccessibilityLabel(attribution)

        let usage = readOnly ? nil : pane.usage
        showsUsage = usage != nil
        contextRing.configure(usage?.context, palette: palette)
        usageMeter.configure(usage?.consumption, palette: palette)

        // Both act on the active tab's agent session: a reviewable pane has
        // one (contract 5).
        showsReview = pane.reviewable && !readOnly
        reviewButton.isHidden = !showsReview
        reviewButton.colors = .resolve(palette, danger: false)
        linkButton.isHidden = !showsReview
        linkButton.colors = .resolve(palette, danger: false)
        // Its name in the grid's own tip on hover, like the readouts beside it.
        linkButton.tipPalette = palette
        if let tip = copiedTip, !showsReview || pane.activeTab?.sessionId != copiedSession {
            tip.dismiss(for: linkButton)
            copiedTip = nil
        }

        for button in [plusButton, minimizeButton, maximizeButton, closeButton] {
            button.isHidden = readOnly
        }
        plusButton.colors = .resolve(palette, danger: false)
        minimizeButton.colors = .resolve(palette, danger: false)
        maximizeButton.colors = .resolve(palette, danger: false)
        maximizeButton.glyph = state.maximized ? .restore : .maximize
        maximizeButton.name = state.maximized ? "Restore" : "Maximize"
        closeButton.colors = .resolve(palette, danger: true)

        // The sheet's own fill; a review link tints it.
        let newFill = if state.reviewHover {
            palette.headerReviewHovered
        } else if state.reviewTint {
            palette.headerReviewLinked
        } else {
            palette.pane
        }
        if newFill != fill {
            // The header's fill moves on the dim fade (180 ms).
            let dim = palette.motion.dim
            animateLayer(layer, "backgroundColor", to: newFill.cgColor,
                         duration: placed && fill != .clear ? dim.duration : 0,
                         timing: MotionLayers.timingFunction(dim.curve))
            fill = newFill
        }
        controlsFade = palette.motion.controls
        let resting = CGFloat(palette.headerControlsOpacity)
        if state.focused != focused || resting != restingOpacity {
            focused = state.focused
            restingOpacity = resting
            updateControls(animated: placed)
        }
    }

    /// The controls at full strength while hovered or focused.
    private func updateControls(animated: Bool) {
        let alpha: CGFloat = hovered || focused ? 1 : restingOpacity
        for control in controls {
            fade(control, to: alpha, duration: animated ? controlsFade.duration : 0,
                 timing: MotionLayers.timingFunction(controlsFade.curve))
        }
    }

    /// The controls' opacity (inspection for tests).
    var controlsOpacity: CGFloat { closeButton.alphaValue }

    override func mouseEntered(with _: NSEvent) { setHovered(true) }
    override func mouseExited(with _: NSEvent) { setHovered(false) }

    func setHovered(_ value: Bool) {
        guard value != hovered else { return }
        hovered = value
        updateControls(animated: true)
        actions.hover(value)
    }

    /// Hidden under the pointer (its pane covered by a maximize, a keyboard
    /// maximize of another pane) there is no `mouseExited`: the hover ends
    /// here, so the controls rest again and a review-linked hover tint does
    /// not stay on every linked header. After the current change, so the
    /// grid is not re-entered while it applies a snapshot.
    override func viewDidHide() {
        super.viewDidHide()
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self, self.isHiddenOrHasHiddenAncestor else { return }
                self.setHovered(false)
            }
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
        view.onContentWidthChange = { [weak self] in
            guard let self, self.placed else { return }
            self.layoutContents(size: self.bounds.size, animated: false)
        }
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
        let count = tabCount ?? slotPlan.count
        // A pane's only tab is a title that hugs its text.
        let solo = tabViews.count == 1 && count == 1 ? tabViews[0].contentWidth : nil
        return HeaderLayout.compute(
            size: size, tabCount: count, showsDot: showsDot, showsReview: showsReview,
            showsLink: showsReview, soloWidth: solo,
            showsDoppel: !doppelMark.text.isEmpty,
            usageWidth: showsUsage ? UsageIndicatorView.pairWidth : 0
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
        doppelMark.isHidden = layout.doppel == nil
        doppelMark.setAccessibilityElement(layout.doppel != nil)
        if let rect = layout.doppel { place(doppelMark, rect, animated: animated) }
        for (index, indicator) in [contextRing, usageMeter].enumerated() {
            indicator.isHidden = layout.usage == nil
            indicator.setAccessibilityElement(layout.usage != nil)
            if let rect = layout.usage {
                let step = UsageIndicatorView.size + HeaderLayout.clusterGap
                let frame = CGRect(
                    x: rect.minX + CGFloat(index) * step, y: rect.minY,
                    width: UsageIndicatorView.size, height: rect.height
                )
                place(indicator, frame, animated: animated)
            }
        }
        if let rect = layout.link { place(linkButton, rect, animated: animated) }
        if let rect = layout.review { place(reviewButton, rect, animated: animated) }
        place(minimizeButton, layout.minimize, animated: animated)
        place(maximizeButton, layout.maximize, animated: animated)
        place(closeButton, layout.close, animated: animated)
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
