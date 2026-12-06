import AppKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// The native chrome for VoiceOver (named buttons, tabs, a splitter that
/// increments) and the read-only chrome of spotlight panes (contract 9).
/// Web-body panes in a plain host view: no window, no Ghostty surface.
@MainActor
final class ChromeAccessibilityTests: XCTestCase {
    private var host: NSView!
    private var grid: GridView!
    private var events: [[String: Any]] = []

    override func setUp() {
        super.setUp()
        host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        events = []
        grid = GridView(emit: { [unowned self] event in self.events.append(event.payload) })
        host.addSubview(grid)
    }

    override func tearDown() {
        grid.tearDown()
        grid = nil
        host = nil
        super.tearDown()
    }

    private func snapshot(maximized: String? = nil, spotlight: Bool = false) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 0, width: 800, height: 600),
            maximized: maximized,
            panes: [
                GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "shell",
                         activeTabId: "ta", tabs: [GridTab(id: "ta", label: "zsh")]),
                GridPane(id: "b", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "claude-code",
                         activeTabId: "tb",
                         tabs: [GridTab(id: "tb", label: "agent", renamable: true), GridTab(id: "tc")],
                         draggable: true, reviewable: true, spotlight: spotlight),
            ],
            dividers: [
                GridDivider(id: "0/1", orientation: .vertical,
                            rect: LayoutRect(x: 4970, y: 0, w: 60, h: 10000), path: [0], index: 0),
            ],
            dropTargets: true
        )
    }

    private func descendants<T: NSView>(_: T.Type, of view: NSView) -> [T] {
        view.subviews.flatMap { child -> [T] in
            ((child as? T).map { [$0] } ?? []) + descendants(T.self, of: child)
        }
    }

    private func buttons(_ pane: String) throws -> [String: GlyphButton] {
        let header = try XCTUnwrap(grid.paneView(pane)?.headerView)
        var byName: [String: GlyphButton] = [:]
        for button in descendants(GlyphButton.self, of: header) where button.isAccessibilityElement() {
            byName[button.accessibilityLabel() ?? ""] = button
        }
        return byName
    }

    private func types() -> [String] { events.compactMap { $0["type"] as? String } }

    // MARK: Accessibility

    func testHeaderControlsAreNamedButtonsWithTooltips() throws {
        grid.apply(snapshot())
        let controls = try buttons("b")
        XCTAssertEqual(
            Set(controls.keys),
            ["New tab", "Copy session reference", "Review this session", "Minimize to dock", "Maximize",
             "Close", "Close tab"]
        )
        for (name, button) in controls {
            XCTAssertEqual(button.accessibilityRole(), .button, name)
            if button.tipPalette != nil {
                XCTAssertNil(button.toolTip, "\(name): the grid's own tip instead")
            } else {
                XCTAssertEqual(button.toolTip, name, "every header control has its tooltip")
            }
        }
        XCTAssertNotNil(try XCTUnwrap(controls["Copy session reference"]).tipPalette)
        // A pane that is not reviewable has no review or link button for VoiceOver.
        XCTAssertNil(try buttons("a")["Review this session"])
        XCTAssertNil(try buttons("a")["Copy session reference"])
        XCTAssertTrue(try XCTUnwrap(controls["Minimize to dock"]).accessibilityPerformPress())
        XCTAssertTrue(try XCTUnwrap(controls["New tab"]).accessibilityPerformPress())
        XCTAssertEqual(types(), ["pane-minimize", "tab-new"])
        XCTAssertEqual(events.map { $0["pane"] as? String }, ["b", "b"])

        grid.apply(snapshot(maximized: "b"))
        let maximized = try buttons("b")
        XCTAssertNil(maximized["Maximize"])
        XCTAssertEqual(maximized["Restore"]?.toolTip, "Restore", "follows the glyph")
    }

    func testTabsAreRadioButtonsThatSelect() throws {
        grid.apply(snapshot())
        let header = try XCTUnwrap(grid.paneView("b")?.headerView)
        let tabs = descendants(TabView.self, of: header)
        XCTAssertEqual(tabs.map(\.tabId), ["tb", "tc"])
        XCTAssertEqual(tabs.map { $0.accessibilityRole() }, [.radioButton, .radioButton])
        XCTAssertEqual(tabs.map { $0.accessibilityLabel() }, ["agent", "Claude Code"], "an unlabelled tab: its harness")
        XCTAssertEqual(tabs.map { $0.accessibilityValue() as? NSNumber }, [1, 0], "the active one is selected")
        XCTAssertTrue(tabs[1].accessibilityPerformPress())
        XCTAssertEqual(types(), ["tab-select"])
        XCTAssertEqual(events.last?["tab"] as? String, "tc")
    }

    func testTheCompletionDotAndWorkingDotsAreNamedWhileShown() throws {
        var snap = snapshot()
        snap.panes[1].tabs = [
            GridTab(id: "tb", label: "agent", state: "working"),
            GridTab(id: "tc", state: "completed", unread: true),
        ]
        grid.apply(snap)
        let header = try XCTUnwrap(grid.paneView("b")?.headerView)
        func statuses() -> Set<String> {
            Set(descendants(NSView.self, of: header)
                .filter { $0.isAccessibilityElement() && $0.accessibilityRole() == .staticText }
                .compactMap { $0.accessibilityLabel() })
        }
        XCTAssertEqual(statuses(), ["Completed harness in this pane", "Working"])
        grid.apply(snapshot())
        XCTAssertEqual(statuses(), [], "nothing to announce when neither shows")
    }

    func testActiveSessionReadoutsAreAccessibleAndFollowTheSnapshot() throws {
        var snap = snapshot()
        let attribution = "Started by doppel for: Update docs"
        let usage = GridPaneUsage(
            context: .init(percent: 90, tooltip: "Context window: 90% used", warning: true),
            consumption: .init(percent: nil, tooltip: "Session usage: 12k tokens")
        )
        snap.panes[1].doppelAttribution = attribution
        snap.panes[1].usage = usage
        grid.apply(snap)
        let header = try XCTUnwrap(grid.paneView("b")?.headerView)
        XCTAssertEqual(header.doppelMark.text, "x²")
        XCTAssertEqual(header.doppelMark.toolTip, attribution)
        XCTAssertTrue(header.doppelMark.isAccessibilityElement())
        XCTAssertEqual(header.contextRing.tip, usage.context.tooltip)
        XCTAssertEqual(header.contextRing.accessibilityLabel(), usage.context.tooltip)
        XCTAssertEqual(header.contextRing.color, GridPalette(snap.theme).stateWaiting)
        XCTAssertEqual(header.usageMeter.tip, usage.consumption.tooltip)
        XCTAssertEqual(header.usageMeter.accessibilityLabel(), usage.consumption.tooltip)
        XCTAssertTrue(header.contextRing.isAccessibilityElement())
        XCTAssertTrue(header.usageMeter.isAccessibilityElement())
        XCTAssertLessThanOrEqual(header.contextRing.frame.maxX, header.usageMeter.frame.minX)
        XCTAssertLessThanOrEqual(header.usageMeter.frame.maxX, header.doppelMark.frame.minX)
        for indicator in [header.contextRing, header.usageMeter] {
            let point = CGPoint(x: indicator.bounds.midX, y: indicator.bounds.midY)
            XCTAssertTrue(
                grid.hitTest(indicator.convert(point, to: host)) === indicator,
                "The pointer reaches each indicator"
            )
            // One row with the window buttons: their slot, and their fade.
            XCTAssertEqual(indicator.frame.size, CGSize(width: HeaderLayout.buttonSize, height: HeaderLayout.buttonSize))
            XCTAssertEqual(indicator.alphaValue, header.controlsOpacity)
        }

        // Hovering shows the grid's own tip, clear of the indicator and inside
        // the grid; it follows its text and goes with the indicator.
        header.contextRing.showTip()
        let tip = try XCTUnwrap(grid.subviews.compactMap { $0 as? ChromeTipView }.first)
        XCTAssertFalse(tip.isHidden)
        XCTAssertEqual(tip.text, usage.context.tooltip)
        XCTAssertTrue(grid.subviews.last === tip, "above every pane")
        XCTAssertTrue(grid.bounds.contains(tip.frame))
        let ring = grid.convert(header.contextRing.bounds, from: header.contextRing)
        XCTAssertFalse(tip.frame.intersects(ring))
        XCTAssertNil(grid.hitTest(grid.convert(CGPoint(x: tip.bounds.midX, y: tip.bounds.midY), from: tip)) as? ChromeTipView)
        snap.panes[1].usage?.context.tooltip = "Context window: 91% used"
        grid.apply(snap)
        XCTAssertEqual(tip.text, "Context window: 91% used")
        XCTAssertTrue(grid.subviews.last === tip)

        XCTAssertEqual(UsageIndicatorView.litBars(percent: nil), 3)
        XCTAssertEqual(UsageIndicatorView.litBars(percent: 0), 0)
        XCTAssertEqual(UsageIndicatorView.litBars(percent: 0.4), 1)
        XCTAssertEqual(UsageIndicatorView.litBars(percent: 34), 2)
        XCTAssertEqual(UsageIndicatorView.litBars(percent: 100), 3)

        snap.panes[1].spotlight = true
        grid.apply(snap)
        XCTAssertTrue(header.doppelMark.isHidden)
        XCTAssertTrue(header.contextRing.isHidden)
        XCTAssertTrue(header.usageMeter.isHidden)
        XCTAssertTrue(tip.isHidden, "no tip for a hidden indicator")
    }

    func testPanesAreGroupsNamedByTheirActiveTab() throws {
        grid.apply(snapshot())
        let a = try XCTUnwrap(grid.paneView("a"))
        XCTAssertTrue(a.isAccessibilityElement())
        XCTAssertEqual(a.accessibilityRole(), .group)
        XCTAssertEqual(a.accessibilityLabel(), "zsh")
    }

    func testDividersAreSplittersThatStepTwoPercent() throws {
        grid.apply(snapshot())
        let divider = try XCTUnwrap(grid.dividerView("0/1"))
        XCTAssertTrue(divider.isAccessibilityElement())
        XCTAssertEqual(divider.accessibilityRole(), .splitter)
        XCTAssertEqual(divider.accessibilityLabel(), "Resize columns")
        XCTAssertEqual(divider.accessibilityOrientation(), .vertical)
        XCTAssertEqual(divider.accessibilityValue() as? NSNumber, 50)
        XCTAssertTrue(divider.accessibilityPerformIncrement())
        XCTAssertTrue(divider.accessibilityPerformDecrement())
        XCTAssertEqual(types(), ["divider-move", "divider-move"])
        XCTAssertEqual(events.map { $0["position"] as? Double }, [5200, 4800])
        XCTAssertEqual(events.first?["path"] as? [Int], [0])
    }

    // MARK: Spotlight (contract 9)

    func testASpotlightPaneShowsItsActiveTabAloneAndNoControls() throws {
        grid.apply(snapshot(spotlight: true))
        let pane = try XCTUnwrap(grid.paneView("b"))
        let tabs = descendants(TabView.self, of: pane.headerView)
        XCTAssertEqual(tabs.map(\.tabId), ["tb"], "the active tab's title alone")
        XCTAssertTrue(pane.headerView.readOnly)
        XCTAssertEqual(try buttons("b").keys.sorted(), [], "no `+`, link, review, minimize, maximize or close")
        // Back in the project view the controls return.
        grid.apply(snapshot())
        XCTAssertEqual(try buttons("b").count, 7)
    }

    func testASpotlightPaneReportsNothingButFocus() throws {
        grid.apply(snapshot(spotlight: true))
        let pane = try XCTUnwrap(grid.paneView("b"))
        let actions = pane.headerView.actions
        actions.selectTab("tc")
        actions.closeTab("tb")
        actions.newTab()
        actions.minimize()
        actions.toggleMaximize()
        actions.close()
        actions.review()
        actions.reference()
        actions.renameTab("tb", "x")
        XCTAssertEqual(types(), [], "read-only chrome")
        // A press on its header never becomes a pane drag.
        actions.press(nil, try XCTUnwrap(NSEvent.mouseEvent(
            with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
            context: nil, eventNumber: 0, clickCount: 1, pressure: 1
        )))
        grid.pressMoved(to: CGPoint(x: 600, y: 300))
        XCTAssertFalse(grid.isDragging)
        // VoiceOver cannot press what is not there.
        let tab = try XCTUnwrap(descendants(TabView.self, of: pane.headerView).first)
        XCTAssertTrue(tab.accessibilityPerformPress())
        XCTAssertEqual(types(), [], "selecting the shown tab of a spotlight pane reports nothing")
    }

    // MARK: Smaller fixes

    func testARingOnAnUnplacedPaneIsAnEmptyRectNotNull() {
        let ring = PaneRing(inset: 2, width: 1, color: .white)
        let frame = RingGeometry.frame(ring, paneSize: .zero)
        XCTAssertFalse(frame.isNull)
        XCTAssertEqual(frame, CGRect(x: 0, y: 0, width: 0, height: 0))
        XCTAssertEqual(RingGeometry.frame(ring, paneSize: CGSize(width: 100, height: 50)),
                       CGRect(x: 2, y: 2, width: 96, height: 46))
    }

    /// A first selection lands on the matches Ghostty has when it fires, so
    /// matches that arrived while it waited do not move the index off it.
    func testAFirstSelectionLandsOnTheEndItTargets() {
        var wrapped = SearchState(query: "x", total: 3)
        _ = wrapped.step(.start)
        _ = wrapped.step(.older)
        _ = wrapped.step(.older)
        XCTAssertEqual(wrapped.step(.older), .wrap(.next))
        wrapped.landed(total: 5, navigations: [.next])
        XCTAssertEqual(wrapped.index, 0, "the newest of all five")
        XCTAssertEqual(wrapped.total, 5)
        var queued = SearchState(query: "x", total: 3)
        queued.landed(total: 4, navigations: [.next, .next, .next, .next, .next])
        XCTAssertEqual(queued.index, 3, "steps stop at the oldest")
        var oldest = SearchState(query: "x", total: 3)
        oldest.landed(total: 6, navigations: [.previous, .previous])
        XCTAssertEqual(oldest.index, 4)
        var none = SearchState(query: "x", total: 3)
        none.landed(total: 0, navigations: [.next])
        XCTAssertEqual(none.index, -1)
        var uncounted = SearchState(query: "x", total: nil)
        uncounted.landed(total: 9, navigations: [.next])
        XCTAssertEqual([uncounted.total, uncounted.index], [0, -1])
    }
}
