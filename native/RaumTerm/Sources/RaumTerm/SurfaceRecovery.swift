import CoreGraphics
import Foundation
import OSLog

// Contract 9: a terminal whose Ghostty surface was not built. The view then
// stays empty and nothing reports it. The grid notices, tells the web
// (`terminal-surface`), and tries again until a surface is built or the
// terminal goes: with backoff while a display is active; while none is, when
// the displays wake (`SurfaceRetry`).
//
// The cause seen on this machine (measured): while the displays sleep there
// is no active display, `CVDisplayLinkCreateWithActiveCGDisplays` fails
// (kCVReturnInvalidArgument), and Ghostty, which makes one per surface with
// `window-vsync` on, maps that to `error.OutOfMemory` and refuses every new
// surface (`pkg/macos/video/display_link.zig`). Memory has nothing to do
// with it. Vsync stays on: Ghostty warns that out-of-sync rendering can
// panic macOS 14.4+.

/// The retry schedule of one terminal without a surface.
///
/// While a display is active: short waits that back off. While none is,
/// nothing can be built and waiting is free: the wake and screen-change
/// notifications retry at once (`GridView.displaysWoke`), and a slow retry
/// only covers one that never comes.
struct SurfaceRetry: Equatable {
    /// Seconds before each retry while a display is active: 0.5, 1, 2, 4, 8,
    /// then every 15.
    static var delays: [TimeInterval] = [0.5, 1, 2, 4, 8, 15]
    /// Seconds before the retry while no display is active.
    static var asleepDelay: TimeInterval = 120

    /// Failed attempts so far (the reports number them).
    private(set) var failures = 0
    /// Where in `delays` the next wait is; starts over when the displays wake.
    private var step = 0
    /// The displays woke: the short waits apply until they run out, even if
    /// no display is active yet (a wake can come before its display does).
    private var woke = false

    /// A build failed: the delay before the next attempt.
    mutating func failed(displaysAwake: Bool = true) -> TimeInterval {
        failures += 1
        guard displaysAwake || woke else { return SurfaceRetry.asleepDelay }
        step += 1
        let delays = SurfaceRetry.delays
        if step >= delays.count { woke = false }
        return delays[min(step, delays.count) - 1]
    }

    /// The displays woke: the waits start short again.
    mutating func displaysWoke() {
        step = 0
        woke = true
    }

    /// A surface was built: whether it had failed before (then the web is
    /// told it is back).
    mutating func built() -> Bool {
        defer {
            failures = 0
            step = 0
            woke = false
        }
        return failures > 0
    }
}

/// Whether the Mac has an active display (none while the displays sleep).
enum DisplayState {
    /// Tests replace it.
    nonisolated(unsafe) static var awake: @Sendable () -> Bool = {
        var count: UInt32 = 0
        return CGGetActiveDisplayList(0, nil, &count) == .success && count > 0
    }
}

/// What a failed attempt reports (`terminal-surface`, `state: "failed"`).
struct SurfaceFailure: Equatable {
    var attempt: Int
    var retryInMs: Int
    /// `display-asleep` when no display was active (Ghostty's display link
    /// cannot be made then, whatever its log says), else `out-of-memory`
    /// when Ghostty says so, else `unknown`.
    var reason: String
    /// Ghostty's error name (`OutOfMemory`), nil when its log has none.
    var detail: String?

    init(attempt: Int, retryIn delay: TimeInterval, ghosttyError: String?, displaysAwake: Bool = true) {
        self.attempt = attempt
        retryInMs = Int((delay * 1000).rounded())
        detail = ghosttyError
        reason = if !displaysAwake {
            "display-asleep"
        } else if ghosttyError == "OutOfMemory" {
            "out-of-memory"
        } else {
            "unknown"
        }
    }
}

/// Ghostty's own log, which it writes to this process's unified log
/// (subsystem `com.mitchellh.ghostty`). Its lines do not name the surface,
/// but surfaces are built one at a time on the main thread, so the refusal
/// logged between an attempt's start and its check is that attempt's and
/// no other's. Reading the log takes seconds (2.2 s measured): a failure is
/// reported at once without its error, and again when a read finds it.
enum GhosttyLog {
    /// A refused surface's error in the log (`OutOfMemory`) and when it was
    /// logged.
    struct Entry: Equatable, Sendable {
        var date: Date
        var error: String
    }

    /// Reads the entries since a date, oldest first; tests replace it.
    nonisolated(unsafe) static var reader: @Sendable (Date) -> [Entry] = { surfaceErrors(since: $0) }

    private struct Request {
        var window: ClosedRange<Date>
        var done: @MainActor (String?) -> Void
    }

    /// The requests the read in flight answers (nil: none in flight).
    @MainActor private static var answering: [Request]?
    /// Requests made during a read, for the next one.
    @MainActor private static var queued: [Request] = []
    /// Whether a read is in flight (inspection for tests).
    @MainActor static var isReading: Bool { answering != nil }

    /// The error Ghostty logged within `window` (one attempt: from its start
    /// to its check), or nil, passed to `done` on the main thread. One read
    /// at a time: a request made during a read waits for the next one, which
    /// starts after its attempt and so can see its line.
    @MainActor
    static func surfaceError(in window: ClosedRange<Date>, done: @escaping @MainActor (String?) -> Void) {
        queued.append(Request(window: window, done: done))
        readNext()
    }

    @MainActor
    private static func readNext() {
        guard answering == nil, let since = queued.map(\.window.lowerBound).min() else { return }
        answering = queued
        queued = []
        let read = reader
        DispatchQueue.global(qos: .utility).async {
            let entries = read(since)
            onMain {
                let requests = answering ?? []
                answering = nil
                for request in requests {
                    request.done(entries.last { request.window.contains($0.date) }?.error)
                }
                readNext()
            }
        }
    }

    /// The refused surfaces' errors since `date`
    /// (`error initializing surface err=error.<Name>` → `<Name>`), oldest
    /// first. Reads the log store: call it off the main thread.
    static func surfaceErrors(since date: Date) -> [Entry] {
        guard let store = try? OSLogStore(scope: .currentProcessIdentifier),
              let entries = try? store.getEntries(
                  at: store.position(date: date),
                  matching: NSPredicate(format: "subsystem == %@", "com.mitchellh.ghostty")
              )
        else { return [] }
        var found: [Entry] = []
        for case let entry as OSLogEntryLog in entries {
            if let name = errorName(in: entry.composedMessage) { found.append(Entry(date: entry.date, error: name)) }
        }
        return found
    }

    /// `<Name>` of `… error initializing surface err=error.<Name>`.
    static func errorName(in message: String) -> String? {
        guard let range = message.range(of: "error initializing surface err=error.") else { return nil }
        let name = message[range.upperBound...].prefix { $0.isLetter || $0.isNumber || $0 == "_" }
        return name.isEmpty ? nil : String(name)
    }
}
