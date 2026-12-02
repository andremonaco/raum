import Foundation
@testable import RaumTerm
import XCTest

/// Contract 8 as plain logic: when a terminal asks for deeper history, how a
/// seed's bytes and the live output after it are routed, and how the
/// viewport is put back.
final class TerminalHistoryTests: XCTestCase {
    // MARK: Viewport

    func testDistanceFromTheBottom() {
        let mid = TerminalViewport(total: 500, offset: 100, length: 40)
        XCTAssertEqual(mid.rowsBelow, 360)
        XCTAssertFalse(mid.atBottom)
        XCTAssertTrue(mid.hasScrollback)
        let bottom = TerminalViewport(total: 500, offset: 460, length: 40)
        XCTAssertEqual(bottom.rowsBelow, 0)
        XCTAssertTrue(bottom.atBottom)
        // The alternate screen: no scrollback, always at the bottom.
        let alternate = TerminalViewport(total: 40, offset: 0, length: 40)
        XCTAssertFalse(alternate.hasScrollback)
        XCTAssertTrue(alternate.atBottom)
        // Nonsense from a racing report never underflows.
        XCTAssertEqual(TerminalViewport(total: 10, offset: 30, length: 40).rowsBelow, 0)
    }

    // MARK: When to ask

    private func rows(_ offset: UInt64, total: UInt64 = 10000, length: UInt64 = 40) -> TerminalViewport {
        TerminalViewport(total: total, offset: offset, length: length)
    }

    func testTheTopBandIsOneScreen() {
        XCTAssertEqual(HistoryTrigger.prefetchRows(length: 40), 40)
        XCTAssertEqual(HistoryTrigger.prefetchRows(length: 0), 1)
    }

    func testAUserScrollIntoTheTopBandAsksOnce() {
        var trigger = HistoryTrigger()
        XCTAssertFalse(trigger.update(rows(9960), userScrolled: false, now: 0), "at the bottom")
        XCTAssertFalse(trigger.update(rows(500), userScrolled: true, now: 1), "scrolled up, not near the top")
        XCTAssertFalse(trigger.update(rows(41), userScrolled: true, now: 1.1), "one row short of the band")
        XCTAssertTrue(trigger.update(rows(40), userScrolled: true, now: 1.2), "within one screen of the top")
        XCTAssertFalse(trigger.armed)
        XCTAssertFalse(trigger.update(rows(10), userScrolled: true, now: 1.3), "once per arrival")
        XCTAssertFalse(trigger.update(rows(0), userScrolled: true, now: 1.4))
    }

    func testOnlyTheUsersScrollingAsks() {
        var trigger = HistoryTrigger()
        _ = trigger.update(rows(500), userScrolled: false, now: 0)
        // A search step, a resize or trimmed scrollback moving the viewport up.
        XCTAssertFalse(trigger.update(rows(20), userScrolled: false, now: 1))
        // Still armed: the user's next scroll up in the band asks.
        XCTAssertTrue(trigger.armed)
        XCTAssertTrue(trigger.update(rows(10), userScrolled: true, now: 2))
    }

    func testMovingDownInTheBandDoesNotAsk() {
        var trigger = HistoryTrigger()
        _ = trigger.update(rows(5), userScrolled: false, now: 0)
        XCTAssertFalse(trigger.update(rows(30), userScrolled: true, now: 1), "down, not up")
    }

    func testNeverWithoutScrollback() {
        var trigger = HistoryTrigger()
        // The alternate screen, and a short history whose bottom is in the
        // band: the viewport is at the bottom, there is nothing above to load.
        XCTAssertFalse(trigger.update(rows(0, total: 40), userScrolled: true, now: 0))
        XCTAssertFalse(trigger.update(rows(0, total: 40), userScrolled: true, now: 0.1))
        _ = trigger.update(rows(20, total: 60), userScrolled: true, now: 1)
        XCTAssertFalse(trigger.update(rows(20, total: 60), userScrolled: true, now: 1.1))
    }

    func testLeavingTheTopAndComingBackAsksAgain() {
        var trigger = HistoryTrigger()
        _ = trigger.update(rows(500), userScrolled: true, now: 0)
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 1))
        // Down a little (still within two screens): not re-armed.
        _ = trigger.update(rows(75), userScrolled: true, now: 5)
        XCTAssertFalse(trigger.update(rows(30), userScrolled: true, now: 5.1))
        // More than two screens below the top: re-armed.
        _ = trigger.update(rows(81), userScrolled: true, now: 6)
        XCTAssertTrue(trigger.armed)
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 6.1))
        // Back at the bottom re-arms too.
        _ = trigger.update(rows(9960), userScrolled: true, now: 10)
        _ = trigger.update(rows(500), userScrolled: true, now: 10.1)
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 10.2))
    }

    func testARequestInFlightIsNotRepeated() {
        var trigger = HistoryTrigger()
        _ = trigger.update(rows(500), userScrolled: true, now: 0)
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 1))
        _ = trigger.update(rows(200), userScrolled: true, now: 1.5)
        XCTAssertFalse(trigger.update(rows(30), userScrolled: true, now: 2), "re-armed, but asked 1 s ago")
        _ = trigger.update(rows(200), userScrolled: true, now: 4.5)
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 4.6), "the backend had nothing older")
    }

    func testASeedNeverAsksAndADeeperOneReArms() {
        var trigger = HistoryTrigger()
        _ = trigger.update(rows(500), userScrolled: true, now: 0)
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 1))
        trigger.seedStarted()
        XCTAssertFalse(trigger.update(rows(10), userScrolled: true, now: 1.1), "not while seeding")
        trigger.seedLanded(now: 1.2)
        // The seed's report: 10 000 rows more above, viewport on the same rows.
        XCTAssertFalse(trigger.update(rows(10010, total: 20000), userScrolled: true, now: 1.25))
        XCTAssertTrue(trigger.armed)
        // The user scrolls up to the new top: asks again, no cooldown left.
        _ = trigger.update(rows(5000, total: 20000), userScrolled: true, now: 1.5)
        XCTAssertTrue(trigger.update(rows(35, total: 20000), userScrolled: true, now: 2))
    }

    func testASeedThatAddedNothingDoesNotReArm() {
        var trigger = HistoryTrigger()
        _ = trigger.update(rows(500), userScrolled: true, now: 0)
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 1))
        trigger.seedStarted()
        trigger.seedLanded(now: 1.2)
        XCTAssertFalse(trigger.update(rows(30), userScrolled: true, now: 1.3), "same content: the seed's report")
        XCTAssertFalse(trigger.armed)
        XCTAssertFalse(trigger.update(rows(10), userScrolled: true, now: 1.4), "still at the same top")
    }

    func testAnOldSeedReportWindowIsNotTheSeeds() {
        var trigger = HistoryTrigger()
        _ = trigger.update(rows(500), userScrolled: true, now: 0)
        trigger.seedStarted()
        trigger.seedLanded(now: 1)
        // No report came within the window (nothing changed): the next one
        // is the user's again.
        XCTAssertTrue(trigger.update(rows(30), userScrolled: true, now: 5))
    }

    // MARK: Seed bytes

    private let end = SeedGate.syncEnd

    private func bytes(_ text: String) -> Data { Data(text.utf8) }

    private func joined(_ chunks: [Data]) -> Data { chunks.reduce(into: Data()) { $0.append($1) } }

    func testOutsideASeedBytesPass() {
        var gate = SeedGate()
        XCTAssertEqual(gate.feed(bytes("live")), [bytes("live")])
        XCTAssertNil(gate.end(), "an end without a begin is ignored")
        XCTAssertNil(gate.settle(1))
        XCTAssertEqual(gate.abandon(), [])
    }

    func testTheSeedsClosingSyncEndWaitsForTheRestore() throws {
        var gate = SeedGate()
        let begin = gate.begin(next: 7)
        XCTAssertEqual(begin.deliver, [])
        XCTAssertTrue(begin.fresh)
        XCTAssertEqual(gate.generation, 7)
        var delivered: [Data] = []
        let seed = bytes("\u{1b}c\u{1b}[?2026hold rows\r\nscreen") + end
        delivered += gate.feed(seed)
        XCTAssertFalse(joined(delivered).isEmpty)
        let ended = try XCTUnwrap(gate.end())
        XCTAssertEqual(ended.generation, 7)
        delivered += ended.deliver
        XCTAssertEqual(joined(delivered), bytes("\u{1b}c\u{1b}[?2026hold rows\r\nscreen"), "all but the closing END")
        XCTAssertTrue(gate.endHeld)
        XCTAssertEqual(gate.phase, .settling)
        // Live output after the seed waits for the restore.
        XCTAssertEqual(gate.feed(bytes("live 1")), [])
        XCTAssertEqual(gate.feed(bytes("live 2")), [])
        XCTAssertNil(gate.settle(6), "another window's restore")
        let settled = try XCTUnwrap(gate.settle(7))
        XCTAssertEqual(settled, [end, bytes("live 1"), bytes("live 2")])
        XCTAssertEqual(gate.phase, .open)
        XCTAssertEqual(gate.feed(bytes("live 3")), [bytes("live 3")])
    }

    func testASyncEndSplitAcrossFeedsIsRecognized() throws {
        var gate = SeedGate()
        _ = gate.begin(next: 1)
        var delivered: [Data] = []
        delivered += gate.feed(bytes("rows\u{1b}[?20"))
        delivered += gate.feed(bytes("2"))
        delivered += gate.feed(bytes("6l"))
        delivered += try XCTUnwrap(gate.end()).deliver
        XCTAssertEqual(joined(delivered), bytes("rows"))
        XCTAssertTrue(gate.endHeld)
    }

    func testTinyChunksPassInOrder() throws {
        var gate = SeedGate()
        _ = gate.begin(next: 1)
        var delivered: [Data] = []
        for character in "abcdefghijklmnop" { delivered += gate.feed(bytes(String(character))) }
        delivered += try XCTUnwrap(gate.end()).deliver
        XCTAssertEqual(joined(delivered), bytes("abcdefghijklmnop"))
        XCTAssertFalse(gate.endHeld, "no END to keep back")
        XCTAssertEqual(gate.settle(1), [end], "synchronized output is ended anyway")
    }

    func testANewSeedBeforeTheLastSettledContinuesTheWindow() throws {
        var gate = SeedGate()
        _ = gate.begin(next: 1)
        _ = gate.feed(bytes("seed one") + end)
        _ = try XCTUnwrap(gate.end())
        XCTAssertEqual(gate.feed(bytes("live")), [])
        let again = gate.begin(next: 2)
        XCTAssertFalse(again.fresh, "the viewport to keep is still the first one's")
        XCTAssertEqual(again.deliver, [bytes("live")], "held output goes ahead of the new seed, still in sync")
        XCTAssertEqual(gate.generation, 2)
        XCTAssertNil(gate.settle(1), "the first window's restore is stale")
        var delivered = gate.feed(bytes("seed two") + end)
        delivered += try XCTUnwrap(gate.end()).deliver
        XCTAssertEqual(joined(delivered), bytes("seed two"))
        XCTAssertEqual(gate.settle(2), [end])
        // A begin while a seed is still being fed continues it.
        _ = gate.begin(next: 3)
        XCTAssertFalse(gate.begin(next: 4).fresh)
        XCTAssertEqual(gate.generation, 3)
    }

    func testGivingUpLetsEverythingOut() throws {
        var gate = SeedGate()
        _ = gate.begin(next: 1)
        var delivered = gate.feed(bytes("seed"))
        delivered += gate.abandon()
        XCTAssertEqual(joined(delivered), bytes("seed") + end)
        XCTAssertEqual(gate.phase, .open)

        _ = gate.begin(next: 2)
        _ = gate.feed(bytes("seed") + end)
        _ = try XCTUnwrap(gate.end())
        _ = gate.feed(bytes("live"))
        XCTAssertEqual(gate.abandon(), [end, bytes("live")])
        XCTAssertNil(gate.settle(2), "a late restore finds the window gone")
    }

    func testTooMuchHeldOutputGoesOutAtOnce() throws {
        var gate = SeedGate()
        _ = gate.begin(next: 1)
        _ = gate.feed(bytes("seed") + end)
        _ = try XCTUnwrap(gate.end())
        let big = Data(count: SeedGate.maxHeldBytes)
        XCTAssertEqual(gate.feed(big), [])
        XCTAssertEqual(gate.feed(bytes("x")), [end, big, bytes("x")])
        XCTAssertEqual(gate.phase, .open)
    }

    // MARK: Surface limits

    func testCapacityFollowsTheMeasuredRowCost() {
        // Measured: 64 MiB held 45,002 rows at 117 columns; the estimate stays below.
        let estimate = ScrollbackTiers.capacity(limit: 64 * ScrollbackTiers.mib, columns: 117)
        XCTAssertLessThanOrEqual(estimate, 45002)
        XCTAssertGreaterThan(estimate, 42000)
        XCTAssertGreaterThan(
            ScrollbackTiers.capacity(limit: ScrollbackTiers.base, columns: 120),
            ScrollbackTiers.capacity(limit: ScrollbackTiers.base, columns: 240)
        )
        XCTAssertEqual(ScrollbackTiers.base, TerminalScrollback.limitBytes)
        XCTAssertEqual(ScrollbackTiers.deepest, 320 * ScrollbackTiers.mib)
    }

    func testASeedGetsTheSmallestSurfaceThatHoldsIt() {
        XCTAssertNil(ScrollbackTiers.limit(forRows: 0, columns: 117, screenRows: 40), "unknown: keep the surface")
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 10000, columns: 117, screenRows: 40), ScrollbackTiers.base)
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 10000, columns: 250, screenRows: 40), ScrollbackTiers.base)
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 10000, columns: 300, screenRows: 40), 64 * ScrollbackTiers.mib,
                       "where 32 MiB holds fewer than the seed, the next tier")
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 20000, columns: 117, screenRows: 40), ScrollbackTiers.base,
                       "an ordinary seed (a continued shell's 10,000 + 10,000) that fits stays on the base")
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 20000, columns: 150, screenRows: 40), 64 * ScrollbackTiers.mib,
                       "where it does not fit, the tier that holds it, without headroom")
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 20001, columns: 117, screenRows: 40), 64 * ScrollbackTiers.mib,
                       "dug deeper: headroom")
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 100_000, columns: 117, screenRows: 40), 192 * ScrollbackTiers.mib)
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 90000, columns: 250, screenRows: 40), ScrollbackTiers.deepest)
        XCTAssertEqual(ScrollbackTiers.limit(forRows: 100_000, columns: 400, screenRows: 40), ScrollbackTiers.deepest,
                       "the deepest, even where it holds less")
        XCTAssertFalse(ScrollbackTiers.releasable(lastSeedRows: 20000), "a re-seed would be no smaller")
        XCTAssertTrue(ScrollbackTiers.releasable(lastSeedRows: 30000))
        XCTAssertFalse(ScrollbackTiers.releasable(lastSeedRows: 0))
        for rows in stride(from: 20001, through: 100_000, by: 7919) {
            for columns in [80, 117, 160, 200, 235] {
                let limit = ScrollbackTiers.limit(forRows: rows, columns: columns, screenRows: 50)!
                if limit < ScrollbackTiers.deepest {
                    XCTAssertGreaterThanOrEqual(
                        ScrollbackTiers.capacity(limit: limit, columns: columns),
                        rows + 50 + ScrollbackTiers.headroomRows
                    )
                }
            }
        }
    }

    func testTheDeepestSeedTheBackendMayAskFor() {
        XCTAssertGreaterThan(ScrollbackTiers.maxSeedRows(columns: 120, screenRows: 40), 100_000)
        let wide = ScrollbackTiers.maxSeedRows(columns: 250, screenRows: 40)
        XCTAssertGreaterThan(wide, 90000)
        XCTAssertLessThan(wide, 100_000)
        XCTAssertLessThanOrEqual(
            wide + 40 + ScrollbackTiers.headroomRows,
            ScrollbackTiers.capacity(limit: ScrollbackTiers.deepest, columns: 250)
        )
        XCTAssertEqual(ScrollbackTiers.maxSeedRows(columns: 5000, screenRows: 40), ScrollbackTiers.baseDepth)
    }

    // MARK: Putting the viewport back

    func testTheRestoreScrollsFromTheBottom() {
        XCTAssertEqual(SeedRestore.actions(rowsBelow: 0), ["scroll_to_bottom"])
        XCTAssertEqual(SeedRestore.actions(rowsBelow: 50), ["scroll_to_bottom", "scroll_page_lines:-50"])
        XCTAssertEqual(
            SeedRestore.actions(rowsBelow: 70000),
            ["scroll_to_bottom", "scroll_page_lines:-30000", "scroll_page_lines:-30000", "scroll_page_lines:-10000"]
        )
        XCTAssertLessThanOrEqual(SeedRestore.maxLinesPerAction, UInt64(Int16.max))
    }

    func testTheRestoreHasLandedWhenTheRowsAreBack() {
        // Not yet: the viewport is still where the seed left it.
        XCTAssertFalse(SeedRestore.landed(current: "bottom", expected: "seen", before: "bottom"))
        XCTAssertTrue(SeedRestore.landed(current: "seen", expected: "seen", before: "bottom"))
        // Moved, but the rows differ (reflow): good enough.
        XCTAssertTrue(SeedRestore.landed(current: "almost seen", expected: "seen", before: "bottom"))
        // The rows the user saw are the bottom's.
        XCTAssertTrue(SeedRestore.landed(current: "same", expected: "same", before: "same"))
        XCTAssertTrue(SeedRestore.landed(current: nil, expected: "seen", before: "bottom"))
        XCTAssertTrue(SeedRestore.landed(current: "x", expected: nil, before: nil))
    }

    func testTheMatchIsSelectedAgainFromTheNearerEndOrNotAtAll() {
        var state = SearchState(query: "x", total: 10)
        XCTAssertNil(state.reselection(maxSteps: 500), "nothing selected")
        _ = state.step(.start)
        _ = state.step(.older)
        XCTAssertEqual(state.reselection(maxSteps: 500)?.navigation, .next)
        XCTAssertEqual(state.reselection(maxSteps: 500)?.steps, 2, "index 1: newest, then one older")
        for _ in 0 ..< 7 { _ = state.step(.older) }
        XCTAssertEqual(state.index, 8)
        XCTAssertEqual(state.reselection(maxSteps: 500)?.navigation, .previous)
        XCTAssertEqual(state.reselection(maxSteps: 500)?.steps, 2, "index 8 of 10: oldest, then one newer")
        state.reseeded(2000)
        XCTAssertEqual(state.reselection(maxSteps: 500)?.navigation, .next, "9 steps from the newest, 1,992 from the oldest")
        XCTAssertEqual(state.reselection(maxSteps: 500)?.steps, 9)
        XCTAssertNil(SearchState(query: "x", total: nil).reselection(maxSteps: 500), "uncounted")
        var far = SearchState(query: "x", total: 3000)
        _ = far.step(.start)
        for _ in 0 ..< 1500 { _ = far.step(.older) }
        XCTAssertNil(far.reselection(maxSteps: 500))
        far.deselect()
        XCTAssertEqual(far.index, -1)
    }

    // MARK: New terminals' first size

    func testANewTerminalsDefaultSizeNeverLeaves() {
        let registry = GridSessionRegistry()
        let real = GridSize(columns: 117, rows: 21)
        // The default comes first, the real size before the grid knows it.
        registry.awaitFirstSize("a")
        XCTAssertFalse(registry.reportResize("a", columns: 47, rows: 16))
        XCTAssertFalse(registry.reportResize("a", columns: 117, rows: 21))
        XCTAssertEqual(registry.expectFirstSize("a", real), real, "held, and the real size: out now")
        XCTAssertFalse(registry.isAwaitingFirstSize("a"))
        XCTAssertTrue(registry.reportResize("a", columns: 100, rows: 21), "later sizes pass")
        // The grid knows the real size before it is reported.
        registry.awaitFirstSize("b")
        XCTAssertFalse(registry.reportResize("b", columns: 47, rows: 16))
        XCTAssertNil(registry.expectFirstSize("b", real))
        XCTAssertTrue(registry.reportResize("b", columns: 117, rows: 21))
        XCTAssertEqual(registry.size(of: "b"), real)
        // A real size that is Ghostty's default still reports.
        registry.awaitFirstSize("c")
        XCTAssertNil(registry.expectFirstSize("c", GridSize(columns: 47, rows: 16)))
        XCTAssertTrue(registry.reportResize("c", columns: 47, rows: 16))
        // The matching report never comes: the wait ends with the latest.
        registry.awaitFirstSize("d")
        XCTAssertFalse(registry.reportResize("d", columns: 47, rows: 16))
        XCTAssertNil(registry.expectFirstSize("d", real))
        XCTAssertFalse(registry.reportResize("d", columns: 90, rows: 20))
        XCTAssertEqual(registry.endFirstSizeWait("d"), GridSize(columns: 90, rows: 20))
        XCTAssertTrue(registry.reportResize("d", columns: 91, rows: 20))
        XCTAssertNil(registry.endFirstSizeWait("a"), "nothing waits")
        // No surface ever (never in a window, parked first): nothing is held,
        // and the session going away ends the wait.
        registry.awaitFirstSize("e")
        XCTAssertTrue(registry.isAwaitingFirstSize("e"))
        registry.release("e")
        XCTAssertFalse(registry.isAwaitingFirstSize("e"))
    }

    func testASeedKeepsTheSelectedMatch() {
        var state = SearchState(query: "x", total: 5)
        _ = state.step(.start)
        _ = state.step(.older)
        XCTAssertEqual(state.index, 1)
        state.reseeded(12)
        XCTAssertEqual(state.total, 12, "older matches were added")
        XCTAssertEqual(state.index, 1, "the same match, counted from the newest")
        state.reseeded(1)
        XCTAssertEqual(state.index, 0)
        state.reseeded(0)
        XCTAssertEqual(state.index, -1)
        var uncounted = SearchState(query: "x", total: nil)
        uncounted.reseeded(4)
        XCTAssertEqual(uncounted.total, 0)
    }

    func testTheHistoryRequestPayload() throws {
        let json = try XCTUnwrap(GridEvent.historyRequest(sessionId: "s1", rows: 10040, maxRows: 94000).json)
        let payload = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(json.utf8)) as? [String: Any])
        XCTAssertEqual(payload["type"] as? String, "history-request")
        XCTAssertEqual(payload["sessionId"] as? String, "s1")
        XCTAssertEqual(payload["rows"] as? Int, 10040)
        XCTAssertEqual(payload["maxRows"] as? Int, 94000)
        XCTAssertEqual(payload.count, 4)
        let release = try XCTUnwrap(GridEvent.historyRelease(sessionId: "s1").json)
        let released = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(release.utf8)) as? [String: Any])
        XCTAssertEqual(released["type"] as? String, "history-release")
        XCTAssertEqual(released["sessionId"] as? String, "s1")
        XCTAssertEqual(released.count, 2)
    }
}
