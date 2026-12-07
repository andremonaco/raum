import AppKit
import WebKit

/// The webview, as the cover sees it: the app's is `WebKitPage`, tests pass
/// their own.
@MainActor
protocol CoverablePage: AnyObject {
    /// The view the cover lies over; nil while there is none.
    var view: NSView? { get }
    /// A picture of the page as it is now (nil: none could be taken).
    func snapshot(_ done: @escaping @MainActor (NSImage?) -> Void)
    /// `done` once the page has drawn a new frame and it has reached the screen.
    func afterNextPaint(_ done: @escaping @MainActor () -> Void)
}

/// While raum's window is out of sight, a picture of the webview lies over it,
/// so the window comes back looking the way it did when it left, not black.
///
/// WebKit stops drawing a page whose window is hidden (minimized, behind other
/// windows, on another Space, the app hidden, the screen locked). After a
/// while the system may reclaim the memory its tiles were drawn into, and a
/// window that comes back shows those tiles black around the grid, above and
/// below it, until the page's process wakes up and draws again. The native
/// grid is drawn in this process and is not affected.
///
/// So when the window leaves the screen, WebKit paints a snapshot of the page
/// (it paints it fresh, whatever state its tiles are in) and the picture is
/// laid over the webview, under the grid. When the window comes back, the
/// picture stays until the page has put a new frame on screen, then fades.
/// It never takes the pointer: clicks reach the live page beneath it.
@MainActor
final class WebCover {
    /// How long the picture takes to fade into the live page.
    static let fadeDuration = 0.12
    /// A page that has drawn nothing by then is shown as it is.
    nonisolated static let revealTimeout: TimeInterval = 3

    private let revealTimeout: TimeInterval
    private weak var window: NSWindow?
    /// The cover sits directly under it, above the page.
    private weak var grid: NSView?
    private let page: CoverablePage
    private var observer: NSObjectProtocol?
    private var visible: Bool
    /// Bumped by every hide and return: a snapshot or a paint that answers
    /// an earlier one is stale.
    private var generation: UInt64 = 0
    /// The picture over the page.
    private(set) var cover: PageCover?
    /// A picture fading out.
    private var leaving: PageCover?

    init(
        window: NSWindow, page: CoverablePage, below grid: NSView,
        revealTimeout: TimeInterval = WebCover.revealTimeout
    ) {
        self.revealTimeout = revealTimeout
        self.window = window
        self.grid = grid
        self.page = page
        visible = window.occlusionState.contains(.visible)
        observer = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, let window = self.window else { return }
                self.update(visible: window.occlusionState.contains(.visible))
            }
        }
    }

    func tearDown() {
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        generation &+= 1
        cover?.removeFromSuperview()
        cover = nil
        leaving?.removeFromSuperview()
        leaving = nil
    }

    /// Whether a picture lies over the page (inspection for tests).
    var isCovering: Bool { cover != nil }

    /// The window left the screen (false) or came back (true).
    func update(visible: Bool) {
        guard visible != self.visible else { return }
        self.visible = visible
        generation &+= 1
        if visible { reveal(generation) } else { capture(generation) }
    }

    private func capture(_ current: UInt64) {
        // Whatever still lies over the page from the last return is older
        // than what the page shows now.
        remove(animated: false)
        guard let view = page.view, !view.bounds.isEmpty else { return }
        page.snapshot { [weak self] image in
            guard let self, current == self.generation, !self.visible, let image else { return }
            self.install(image)
        }
    }

    private func install(_ image: NSImage) {
        guard let grid, let host = grid.superview, let view = page.view, !view.bounds.isEmpty else { return }
        let frame = view === host ? host.bounds : host.convert(view.bounds, from: view)
        let cover = PageCover(image: image, frame: frame)
        cover.autoresizingMask = [.width, .height]
        host.addSubview(cover, positioned: .below, relativeTo: grid)
        // A picture stretched to a new size shows the page wrong: let the
        // live page show instead, black or not.
        cover.onResize = { [weak self, weak cover] in
            guard let self, let cover, self.cover === cover else { return }
            self.remove(animated: false)
        }
        self.cover = cover
    }

    private func reveal(_ current: UInt64) {
        guard cover != nil else { return }
        page.afterNextPaint { [weak self] in self?.uncover(current) }
        DispatchQueue.main.asyncAfter(deadline: .now() + revealTimeout) { [weak self] in
            MainActor.assumeIsolated { self?.uncover(current) }
        }
    }

    private func uncover(_ current: UInt64) {
        guard current == generation, visible else { return }
        remove(animated: true)
    }

    private func remove(animated: Bool) {
        leaving?.removeFromSuperview()
        leaving = nil
        guard let cover else { return }
        self.cover = nil
        cover.onResize = nil
        guard animated else {
            cover.removeFromSuperview()
            return
        }
        leaving = cover
        fade(cover, to: 0, duration: Self.fadeDuration, timing: cssEaseOut) { [weak self, weak cover] in
            cover?.removeFromSuperview()
            if let self, self.leaving === cover { self.leaving = nil }
        }
    }
}

/// The picture of the page: drawn from its layer's contents, never hit.
@MainActor
final class PageCover: NSView {
    let image: NSImage
    /// The size changed after the picture was laid down.
    var onResize: (() -> Void)?

    init(image: NSImage, frame: NSRect) {
        self.image = image
        super.init(frame: frame)
        wantsLayer = true
        layerContentsRedrawPolicy = .onSetNeedsDisplay
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override var wantsUpdateLayer: Bool { true }

    override func updateLayer() {
        guard let layer else { return }
        let scale = window?.backingScaleFactor ?? layer.contentsScale
        layer.contentsScale = scale
        layer.contents = image.layerContents(forContentsScale: scale)
        layer.contentsGravity = .resize
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        needsDisplay = true
    }

    override func setFrameSize(_ newSize: NSSize) {
        let old = frame.size
        super.setFrameSize(newSize)
        if newSize != old { onResize?() }
    }

    override func hitTest(_: NSPoint) -> NSView? { nil }
}

/// The window's WKWebView.
@MainActor
final class WebKitPage: CoverablePage {
    private let find: () -> NSView?

    init(find: @escaping () -> NSView?) {
        self.find = find
    }

    var view: NSView? { find() as? WKWebView }

    func snapshot(_ done: @escaping @MainActor (NSImage?) -> Void) {
        guard let webView = view as? WKWebView else { return done(nil) }
        // On macOS the page process paints this itself; it does not read the
        // tiles on screen, so it works however long the page has been hidden.
        webView.takeSnapshot(with: nil) { image, _ in
            MainActor.assumeIsolated { done(image) }
        }
    }

    /// The page draws a frame for the first callback and, by the second,
    /// that frame has been handed over and applied (WebKit does not start a
    /// frame before the previous one is on its way to the screen). Then one
    /// screen frame more. Run in the client world: the page's own scripts
    /// neither see it nor can get in its way.
    func afterNextPaint(_ done: @escaping @MainActor () -> Void) {
        guard let webView = view as? WKWebView else { return done() }
        webView.callAsyncJavaScript(
            "await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));",
            arguments: [:], in: nil, in: .defaultClient
        ) { _ in
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.0 / 60) {
                MainActor.assumeIsolated { done() }
            }
        }
    }
}
