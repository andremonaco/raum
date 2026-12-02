import AppKit
import GhosttyTerminal
@testable import RaumTerm
import XCTest

/// Contract 9: a terminal whose Ghostty surface was not built is reported
/// (`terminal-surface`), retried with backoff, and reported again once it
/// is built. Ghostty refusing a surface is simulated with the grid's
/// `surfaceGate` (no app, so no surface), in a borderless window that is
/// never ordered front.
@MainActor
final class SurfaceRecoveryTests: XCTestCase {
    private var window: NSWindow!
    private var grid: GridView!
    private var events: [[String: Any]] = []
    private let delays = SurfaceRetry.delays
    private let asleepDelay = SurfaceRetry.asleepDelay

    override func setUp() {
        super.setUp()
        _ = NSApplication.shared
        gridSessions.setFactory { GridRuntime.makeSession($0) }
        window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 1200, height: 800),
            styleMask: [.borderless], backing: .buffered, defer: true
        )
        window.isReleasedWhenClosed = false
        events = []
        grid = GridView(emit: { [unowned self] event in self.events.append(event.payload) })
        window.contentView?.addSubview(grid)
        GridRuntime.grid = grid
        SurfaceRetry.delays = [0.05, 0.1]
        SurfaceRetry.asleepDelay = 30
        // A read of Ghostty's log another test started finishes first.
        let deadline = Date().addingTimeInterval(10)
        while GhosttyLog.isReading, Date() < deadline {
            RunLoop.current.run(until: Date().addingTimeInterval(0.01))
        }
        GhosttyLog.reader = { _ in [] }
        DisplayState.awake = { true }
    }

    override func tearDown() {
        SurfaceRetry.delays = delays
        SurfaceRetry.asleepDelay = asleepDelay
        GhosttyLog.reader = { GhosttyLog.surfaceErrors(since: $0) }
        DisplayState.awake = {
            var count: UInt32 = 0
            return CGGetActiveDisplayList(0, nil, &count) == .success && count > 0
        }
        GridRuntime.grid = nil
        grid.tearDown()
        grid = nil
        window.close()
        window = nil
        gridSessions.setFactory(nil)
        gridSessions.removeAll()
        super.tearDown()
    }

    private func snapshot(native: Bool = true) -> GridSnapshot {
        GridSnapshot(
            bounds: CSSRect(x: 0, y: 0, width: 1000, height: 400),
            panes: [GridPane(
                id: "p", rect: LayoutRect(x: 0, y: 0, w: 10000, h: 10000), kind: "codex",
                activeTabId: "t", tabs: [GridTab(id: "t", sessionId: "s1", nativeBody: native)]
            )]
        )
    }

    private func surfaceEvents() -> [[String: Any]] {
        events.filter { $0["type"] as? String == "terminal-surface" }
    }

    private func wait(_ what: String, timeout: TimeInterval = 3, until done: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !done(), Date() < deadline {
            RunLoop.current.run(until: Date().addingTimeInterval(0.01))
        }
        XCTAssertTrue(done(), "timed out waiting for \(what)")
    }

    // MARK: Pure parts

    func testTheRetryScheduleBacksOff() {
        SurfaceRetry.delays = [0.5, 1, 2, 4, 8, 15]
        var retry = SurfaceRetry()
        XCTAssertFalse(retry.built(), "built at once: nothing to report")
        let schedule = (0 ..< 8).map { _ in retry.failed() }
        XCTAssertEqual(schedule, [0.5, 1, 2, 4, 8, 15, 15, 15])
        XCTAssertEqual(retry.failures, 8)
        XCTAssertTrue(retry.built(), "built after failures: report it")
        XCTAssertEqual(retry.failures, 0)
        XCTAssertEqual(retry.failed(), 0.5, "a later failure starts over")
        _ = retry.failed()
        _ = retry.failed()
        retry.displaysWoke()
        XCTAssertEqual(retry.failed(), 0.5, "the displays woke: short waits again")
        XCTAssertEqual(retry.failures, 4, "attempts keep counting")
    }

    /// While no display is active only the slow retry is timed (the wake
    /// retries). After a wake the short waits run out first, even if the
    /// display is not active yet.
    func testWhileNoDisplayIsActiveOnlyTheSlowRetryIsTimed() {
        SurfaceRetry.delays = [0.5, 1, 2]
        SurfaceRetry.asleepDelay = 120
        var retry = SurfaceRetry()
        XCTAssertEqual((0 ..< 3).map { _ in retry.failed(displaysAwake: false) }, [120, 120, 120])
        XCTAssertEqual(retry.failed(), 0.5, "a display again: the backoff from its start")
        retry.displaysWoke()
        XCTAssertEqual((0 ..< 4).map { _ in retry.failed(displaysAwake: false) }, [0.5, 1, 2, 120],
                       "a wake before its display: the short waits, then the slow one")
        XCTAssertEqual(retry.failures, 8)
    }

    func testGhosttysReasonIsReadFromItsLogLine() {
        XCTAssertEqual(
            GhosttyLog.errorName(in: "embedded_window: error initializing surface err=error.OutOfMemory"),
            "OutOfMemory"
        )
        XCTAssertEqual(GhosttyLog.errorName(in: "error initializing surface err=error.FontInitFailed (x)"),
                       "FontInitFailed")
        XCTAssertNil(GhosttyLog.errorName(in: "surface: surface closed addr=7b5c038000"))
        XCTAssertEqual(SurfaceFailure(attempt: 1, retryIn: 0.5, ghosttyError: "OutOfMemory").reason, "out-of-memory")
        XCTAssertEqual(SurfaceFailure(attempt: 1, retryIn: 0.5, ghosttyError: "FontInitFailed").reason, "unknown")
        XCTAssertEqual(SurfaceFailure(attempt: 1, retryIn: 0.5, ghosttyError: nil).reason, "unknown")
        let asleep = SurfaceFailure(attempt: 1, retryIn: 0.5, ghosttyError: "OutOfMemory", displaysAwake: false)
        XCTAssertEqual(asleep.reason, "display-asleep", "what Ghostty calls OutOfMemory while no display is active")
        XCTAssertEqual(asleep.detail, "OutOfMemory")
    }

    func testThePayloads() throws {
        let failed = GridEvent.terminalSurface(
            sessionId: "s", failure: SurfaceFailure(attempt: 3, retryIn: 2, ghosttyError: "OutOfMemory"))
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(try XCTUnwrap(failed.json).utf8)) as? [String: Any])
        XCTAssertEqual(json["type"] as? String, "terminal-surface")
        XCTAssertEqual(json["sessionId"] as? String, "s")
        XCTAssertEqual(json["state"] as? String, "failed")
        XCTAssertEqual(json["attempt"] as? Int, 3)
        XCTAssertEqual(json["retryInMs"] as? Int, 2000)
        XCTAssertEqual(json["reason"] as? String, "out-of-memory")
        XCTAssertEqual(json["detail"] as? String, "OutOfMemory")
        let unknown = GridEvent.terminalSurface(sessionId: "s", failure: SurfaceFailure(attempt: 1, retryIn: 0.5, ghosttyError: nil))
        XCTAssertTrue(unknown.payload["detail"] is NSNull, "null, not missing")
        XCTAssertEqual(GridEvent.terminalSurface(sessionId: "s", failure: nil).payload as NSDictionary,
                       ["type": "terminal-surface", "sessionId": "s", "state": "ready"])
    }

    // MARK: Against real surfaces

    /// Refused twice, then built: two `failed` reports with the backoff, a
    /// `ready` one, and the terminal then works like any other (its real
    /// size goes out, output shows).
    func testARefusedSurfaceIsReportedRetriedAndBuilt() throws {
        var refusals = 2
        grid.surfaceGate = {
            guard refusals > 0 else { return true }
            refusals -= 1
            return false
        }
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s1"))
        XCTAssertNil(terminal.surface, "refused")
        XCTAssertTrue(terminal.awaitsSurfaceRetry)
        wait("the surface") { terminal.surface != nil }
        wait("the reports") { surfaceEvents().count == 3 }
        let reports = surfaceEvents()
        XCTAssertEqual(reports.map { $0["state"] as? String }, ["failed", "failed", "ready"])
        XCTAssertEqual(reports.prefix(2).map { $0["attempt"] as? Int }, [1, 2])
        XCTAssertEqual(reports.prefix(2).map { $0["retryInMs"] as? Int }, [50, 100])
        XCTAssertEqual(reports.first?["sessionId"] as? String, "s1")
        XCTAssertEqual(reports.first?["reason"] as? String, "unknown", "the gate is not Ghostty: nothing logged")
        XCTAssertFalse(terminal.awaitsSurfaceRetry)
        wait("its real size") { !events.filter { $0["type"] as? String == "resize" }.isEmpty }
        let bytes = Array("hello\r\n".utf8)
        bytes.withUnsafeBufferPointer { raum_grid_feed("s1", $0.baseAddress, $0.count) }
        terminal.session.waitForPendingOutput()
        RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("hello"))
    }

    /// Ghostty's reason arrives later than the failure (its log takes
    /// seconds to read): the failure is reported at once, then again with
    /// the reason.
    func testTheReasonFollowsWhenGhosttysLogHasIt() throws {
        SurfaceRetry.delays = [5]
        GhosttyLog.reader = { since in [GhosttyLog.Entry(date: since, error: "OutOfMemory")] }
        grid.surfaceGate = { false }
        grid.apply(snapshot())
        XCTAssertEqual(surfaceEvents().first?["reason"] as? String, "unknown", "at once, before the log is read")
        wait("the reason") { surfaceEvents().count == 2 }
        let refined = try XCTUnwrap(surfaceEvents().last)
        XCTAssertEqual(refined["state"] as? String, "failed")
        XCTAssertEqual(refined["attempt"] as? Int, 1, "the same failure")
        XCTAssertEqual(refined["reason"] as? String, "out-of-memory")
        XCTAssertEqual(refined["detail"] as? String, "OutOfMemory")
    }

    /// Ghostty's lines do not name the surface: an attempt takes only the
    /// error logged during it. A later attempt whose own line is missing
    /// says `unknown`, not the earlier attempt's `out-of-memory`.
    func testGhosttysReasonBelongsToItsAttempt() throws {
        SurfaceRetry.delays = [0.3, 30]
        let reads = ReadCount()
        GhosttyLog.reader = { since in
            // The first attempt's line, then only lines from before.
            reads.add() == 1
                ? [GhosttyLog.Entry(date: since, error: "OutOfMemory")]
                : [GhosttyLog.Entry(date: since.addingTimeInterval(-60), error: "OutOfMemory")]
        }
        grid.surfaceGate = { false }
        grid.apply(snapshot())
        wait("the first attempt's reason") { surfaceEvents().count == 2 }
        XCTAssertEqual(surfaceEvents().last?["reason"] as? String, "out-of-memory")
        wait("the second attempt") { surfaceEvents().count == 3 }
        let second = try XCTUnwrap(surfaceEvents().last)
        XCTAssertEqual(second["attempt"] as? Int, 2)
        XCTAssertEqual(second["reason"] as? String, "unknown", "not the first attempt's")
        XCTAssertTrue(second["detail"] is NSNull)
        wait("its read") { reads.value == 2 && !GhosttyLog.isReading }
        RunLoop.current.run(until: Date().addingTimeInterval(0.05))
        XCTAssertEqual(surfaceEvents().count, 3, "an older line is not this attempt's")
    }

    /// Agents run for hours with the lid closed or the screen asleep, and
    /// raum can be launched then. The grid is made and its first terminal
    /// refused while no display is active (Ghostty refuses every surface
    /// then; simulated by the gate): reported as waiting for the display,
    /// with no log read and no timed retry but the slow one; built the
    /// moment the displays wake, then it reports its size and shows the
    /// output written meanwhile like any other.
    func testAGridLaunchedWhileNoDisplayIsActiveBuildsOnWake() throws {
        DisplayState.awake = { false }
        let reads = ReadCount()
        GhosttyLog.reader = { _ in
            reads.add()
            return []
        }
        grid.removeFromSuperview()
        grid.tearDown()
        grid = GridView(emit: { [unowned self] event in self.events.append(event.payload) })
        window.contentView?.addSubview(grid)
        GridRuntime.grid = grid
        var asleep = true
        grid.surfaceGate = { !asleep }
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s1"))
        XCTAssertNil(terminal.surface)
        let report = try XCTUnwrap(surfaceEvents().first)
        XCTAssertEqual(report["reason"] as? String, "display-asleep")
        XCTAssertEqual(report["retryInMs"] as? Int, 30000, "the slow retry, not the backoff")
        XCTAssertTrue(report["detail"] is NSNull)
        XCTAssertFalse(GhosttyLog.isReading, "the reason is known: no log read")
        RunLoop.current.run(until: Date().addingTimeInterval(0.4))
        XCTAssertEqual(surfaceEvents().count, 1, "no retry on the backoff while asleep")
        XCTAssertEqual(reads.value, 0)
        let output = Array("written while asleep\r\n".utf8)
        output.withUnsafeBufferPointer { raum_grid_feed("s1", $0.baseAddress, $0.count) }
        asleep = false
        DisplayState.awake = { true }
        NSWorkspace.shared.notificationCenter.post(name: NSWorkspace.screensDidWakeNotification, object: nil)
        XCTAssertNotNil(terminal.surface, "built on wake, not in 30 s")
        XCTAssertEqual(surfaceEvents().last?["state"] as? String, "ready")
        XCTAssertFalse(terminal.awaitsSurfaceRetry)
        wait("its real size") { !events.filter { $0["type"] as? String == "resize" }.isEmpty }
        terminal.session.waitForPendingOutput()
        RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        XCTAssertTrue(try XCTUnwrap(terminal.session.readViewportText()).contains("written while asleep"),
                      "output from the sleep is kept for the surface")
        XCTAssertEqual(reads.value, 0)
    }

    /// A wake that is never announced: the slow retry builds it.
    func testTheSlowRetryBuildsWithoutAWake() throws {
        SurfaceRetry.asleepDelay = 0.3
        DisplayState.awake = { false }
        var asleep = true
        grid.surfaceGate = { !asleep }
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s1"))
        wait("the slow retry") { surfaceEvents().count == 2 }
        XCTAssertEqual(surfaceEvents().map { $0["attempt"] as? Int }, [1, 2])
        XCTAssertEqual(surfaceEvents().last?["retryInMs"] as? Int, 300)
        asleep = false
        DisplayState.awake = { true }
        wait("the surface") { terminal.surface != nil }
        XCTAssertEqual(surfaceEvents().last?["state"] as? String, "ready")
    }

    /// A display coming back another way (an external display connected
    /// with the lid closed) changes the screens: that retries at once too.
    func testAScreenChangeRetriesAtOnce() throws {
        SurfaceRetry.delays = [30]
        DisplayState.awake = { false }
        var asleep = true
        grid.surfaceGate = { !asleep }
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s1"))
        XCTAssertNil(terminal.surface)
        asleep = false
        DisplayState.awake = { true }
        NotificationCenter.default.post(name: NSApplication.didChangeScreenParametersNotification, object: nil)
        XCTAssertNotNil(terminal.surface)
        XCTAssertEqual(surfaceEvents().last?["state"] as? String, "ready")
    }

    /// A terminal that goes (parked, closed) while it waits stops retrying.
    func testATerminalThatGoesStopsRetrying() throws {
        SurfaceRetry.delays = [0.3]
        grid.surfaceGate = { false }
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s1"))
        wait("the first report") { surfaceEvents().count == 1 }
        grid.apply(snapshot(native: false))
        XCTAssertNil(grid.terminal(for: "s1"))
        XCTAssertFalse(terminal.awaitsSurfaceRetry)
        RunLoop.current.run(until: Date().addingTimeInterval(0.8))
        XCTAssertEqual(surfaceEvents().count, 1, "no retry after it went")
    }

    /// A surface that is built at once is reported by nobody.
    func testABuiltSurfaceReportsNothing() throws {
        grid.apply(snapshot())
        let terminal = try XCTUnwrap(grid.terminal(for: "s1"))
        XCTAssertNotNil(terminal.surface)
        XCTAssertFalse(terminal.awaitsSurfaceRetry)
        RunLoop.current.run(until: Date().addingTimeInterval(0.2))
        XCTAssertTrue(surfaceEvents().isEmpty)
    }
}

/// Counts the reads of Ghostty's log (they run off the main thread).
private final class ReadCount: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0

    /// One more read; the count so far.
    @discardableResult
    func add() -> Int {
        lock.withLock {
            count += 1
            return count
        }
    }

    var value: Int { lock.withLock { count } }
}
