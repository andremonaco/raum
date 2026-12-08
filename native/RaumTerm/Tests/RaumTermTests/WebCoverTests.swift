import AppKit
@testable import RaumTerm
import WebKit
import XCTest

/// The picture over the webview while the window is out of sight: laid under
/// the grid when the window leaves, kept on its return until the page has
/// painted, never stale, never stretched, never in the pointer's way.
@MainActor
final class WebCoverTests: XCTestCase {
    /// A page whose snapshots and paints the test answers by hand.
    private final class FakePage: CoverablePage {
        let pageView: NSView
        var snapshots: [@MainActor (NSImage?) -> Void] = []
        var paints: [@MainActor () -> Void] = []

        init(_ view: NSView) {
            pageView = view
        }

        var view: NSView? { pageView }
        func snapshot(_ done: @escaping @MainActor (NSImage?) -> Void) { snapshots.append(done) }
        func afterNextPaint(_ done: @escaping @MainActor () -> Void) { paints.append(done) }
    }

    private var window: NSWindow!
    private var pageView: NSView!
    private var grid: NSView!
    private var page: FakePage!
    private var cover: WebCover!

    override func setUpWithError() throws {
        try super.setUpWithError()
        _ = NSApplication.shared
        window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 800, height: 600),
            styleMask: [.borderless], backing: .buffered, defer: true
        )
        window.isReleasedWhenClosed = false
        let content = try XCTUnwrap(window.contentView)
        pageView = NSView(frame: content.bounds)
        pageView.autoresizingMask = [.width, .height]
        content.addSubview(pageView)
        grid = NSView(frame: content.bounds)
        content.addSubview(grid, positioned: .above, relativeTo: nil)
        page = FakePage(pageView)
        cover = WebCover(window: window, page: page, below: grid, revealTimeout: 0.2)
        // The test window is never ordered front: start from "on screen".
        cover.update(visible: true)
        XCTAssertTrue(page.paints.isEmpty, "nothing covered, nothing to wait for")
    }

    override func tearDown() {
        cover.tearDown()
        cover = nil
        window.close()
        window = nil
        super.tearDown()
    }

    private func picture() -> NSImage {
        NSImage(size: NSSize(width: 800, height: 600))
    }

    private func settle(_ seconds: TimeInterval) {
        RunLoop.current.run(until: Date().addingTimeInterval(seconds))
    }

    /// Hide the window and answer the snapshot it asks for.
    private func hideAndCover() throws -> PageCover {
        cover.update(visible: false)
        XCTAssertEqual(page.snapshots.count, 1)
        page.snapshots.removeFirst()(picture())
        return try XCTUnwrap(cover.cover)
    }

    func testLeavingTheScreenLaysThePictureOverThePageUnderTheGrid() throws {
        let picture = try hideAndCover()
        let content = try XCTUnwrap(window.contentView)
        XCTAssertTrue(picture.superview === content)
        let order = content.subviews
        XCTAssertEqual(order.firstIndex(of: picture), order.firstIndex(of: pageView).map { $0 + 1 })
        XCTAssertEqual(order.firstIndex(of: grid), order.firstIndex(of: picture).map { $0 + 1 })
        XCTAssertEqual(picture.frame, pageView.frame)
    }

    func testTheReturnKeepsThePictureUntilThePageHasPainted() throws {
        let picture = try hideAndCover()
        cover.update(visible: true)
        XCTAssertTrue(cover.isCovering, "still black underneath until the page paints")
        XCTAssertEqual(page.paints.count, 1)
        page.paints.removeFirst()()
        XCTAssertFalse(cover.isCovering)
        settle(WebCover.fadeDuration + 0.1)
        XCTAssertNil(picture.superview, "faded out and gone")
    }

    func testAPageThatNeverPaintsIsShownAfterTheTimeout() throws {
        let picture = try hideAndCover()
        cover.update(visible: true)
        settle(0.2 + WebCover.fadeDuration + 0.2)
        XCTAssertFalse(cover.isCovering)
        XCTAssertNil(picture.superview)
    }

    func testASnapshotThatArrivesAfterTheReturnIsDropped() throws {
        cover.update(visible: false)
        cover.update(visible: true)
        page.snapshots.removeFirst()(picture())
        XCTAssertFalse(cover.isCovering)
        XCTAssertFalse(try XCTUnwrap(window.contentView).subviews.contains { $0 is PageCover })
    }

    func testNoPictureNoCoverAndNothingToWaitFor() {
        cover.update(visible: false)
        page.snapshots.removeFirst()(nil)
        XCTAssertFalse(cover.isCovering)
        cover.update(visible: true)
        XCTAssertTrue(page.paints.isEmpty)
    }

    func testAPaintFromAnEarlierReturnDoesNotUncoverANewerPicture() throws {
        let first = try hideAndCover()
        cover.update(visible: true)
        let earlierPaint = page.paints.removeFirst()
        // Gone again before that paint: the old picture goes, a new one comes.
        let second = try hideAndCover()
        XCTAssertNil(first.superview)
        cover.update(visible: true)
        earlierPaint()
        XCTAssertTrue(cover.isCovering, "the earlier return's paint says nothing about this one")
        XCTAssertTrue(cover.cover === second)
        page.paints.removeFirst()()
        XCTAssertFalse(cover.isCovering)
    }

    func testAResizedWindowDropsThePictureRatherThanStretchIt() throws {
        let picture = try hideAndCover()
        window.setContentSize(NSSize(width: 900, height: 600))
        XCTAssertFalse(cover.isCovering)
        XCTAssertNil(picture.superview)
    }

    func testThePictureNeverTakesThePointer() throws {
        let picture = try hideAndCover()
        let content = try XCTUnwrap(window.contentView)
        grid.isHidden = true
        let point = NSPoint(x: 400, y: 300)
        XCTAssertNil(picture.hitTest(point))
        XCTAssertTrue(content.hitTest(point) === pageView)
    }

    func testTearDownTakesThePictureAway() throws {
        let picture = try hideAndCover()
        cover.tearDown()
        XCTAssertNil(picture.superview)
        cover.update(visible: true)
        XCTAssertTrue(page.paints.isEmpty)
    }

    /// The assumption all of it rests on: WebKit paints a snapshot of a page
    /// whose window is not on screen.
    func testWebKitSnapshotsAPageThatIsNotOnScreen() throws {
        let content = try XCTUnwrap(window.contentView)
        let webView = WKWebView(frame: content.bounds)
        content.addSubview(webView, positioned: .below, relativeTo: grid)
        let loaded = expectation(description: "loaded")
        let probe = NavigationProbe { loaded.fulfill() }
        webView.navigationDelegate = probe
        webView.loadHTMLString("<body style='background:#e5e5e5'>raum</body>", baseURL: nil)
        wait(for: [loaded], timeout: 20)
        XCTAssertFalse(window.isVisible)

        let snapped = expectation(description: "snapshot")
        var image: NSImage?
        WebKitPage { webView }.snapshot { taken in
            image = taken
            snapped.fulfill()
        }
        wait(for: [snapped], timeout: 20)
        let taken = try XCTUnwrap(image)
        XCTAssertEqual(taken.size, webView.bounds.size)
        _ = probe
    }

    /// The app's webview is a WKWebView subclass named otherwise (wry's
    /// `WryWebView`): the grid must still hand it to the cover, or nothing
    /// is ever covered.
    func testTheGridFindsAWebViewSubclassWhateverItsName() throws {
        let content = try XCTUnwrap(window.contentView)
        let webView = RenamedPageView(frame: content.bounds)
        content.addSubview(webView)
        let realGrid = GridView(emit: { _ in })
        content.addSubview(realGrid, positioned: .above, relativeTo: nil)
        defer { realGrid.tearDown() }
        XCTAssertTrue(realGrid.webView() === webView)
        XCTAssertTrue(WebKitPage { realGrid.webView() }.view === webView)
    }

    func testWithoutAWebViewThereIsNothingToCover() {
        let page = WebKitPage { NSView() }
        XCTAssertNil(page.view)
        var answered: NSImage?? = .none
        page.snapshot { answered = .some($0) }
        XCTAssertEqual(answered, .some(nil))
    }
}

private final class RenamedPageView: WKWebView {}

private final class NavigationProbe: NSObject, WKNavigationDelegate {
    let finished: () -> Void
    init(_ finished: @escaping () -> Void) {
        self.finished = finished
    }

    func webView(_: WKWebView, didFinish _: WKNavigation!) { finished() }
}
