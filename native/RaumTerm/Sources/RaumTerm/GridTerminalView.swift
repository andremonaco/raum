import AppKit
import GhosttyTerminal

/// The Ghostty view of a grid terminal, with raum's behaviour around it
/// (contract 7):
///
/// - A right click (or Control-click) opens the web's body menu: the grid
///   reports it, and neither Ghostty's own "Copy" menu nor a right-button
///   press for the program happens.
/// - A selection made with the mouse is copied when the button is released
///   (not after a double click, which maximizes the pane, and not when it is
///   blank).
/// (Files dragged from Finder are the grid's, `GridView+FileDrop.swift`;
/// nothing is typed into the terminal.)
///
/// And for contract 8: it reports the user's scrolling (wheel, trackpad,
/// keys), and holds wheel scrolls while a seed replaces the content.
@MainActor
final class GridTerminalView: TerminalView {
    /// A right click or Control-click on the terminal.
    var onContextMenu: ((NSEvent) -> Void)?
    /// A mouse press that may end a selection was released.
    var onSelectionReleased: (() -> Void)?
    /// The user scrolled or pressed a key here (contract 8: only the user's
    /// scrolling asks for deeper history).
    var onUserScroll: (() -> Void)?
    /// While a seed replaces the content (contract 8), wheel and trackpad
    /// scrolls wait instead of moving a viewport about to be put back; they
    /// are replayed in order once it is (`releaseScrolls`).
    var holdsScrolls = false
    private var heldScrolls: [NSEvent] = []
    /// Scrolls kept while holding, at most (a seed lasts milliseconds).
    static let maxHeldScrolls = 256

    /// The press in flight may end a selection worth copying.
    private var copyArmed = false
    /// A Control-click opened the menu: its release is not Ghostty's.
    private var swallowRelease = false

    override init(frame: NSRect) {
        super.init(frame: frame)
    }

    @available(*, unavailable)
    required init?(coder _: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    // MARK: Scrolling and keys (contract 8)

    override func scrollWheel(with event: NSEvent) {
        onUserScroll?()
        if holdsScrolls {
            if heldScrolls.count < Self.maxHeldScrolls { heldScrolls.append(event) }
            return
        }
        super.scrollWheel(with: event)
    }

    /// Stop holding scrolls and replay the held ones, in order.
    func releaseScrolls() {
        replayScrolls(takeHeldScrolls())
    }

    /// Stop holding scrolls and hand the held ones over (to the view that
    /// replaces this one).
    func takeHeldScrolls() -> [NSEvent] {
        holdsScrolls = false
        let events = heldScrolls
        heldScrolls = []
        return events
    }

    /// Scrolls held by another view, as if they arrived here now.
    func replayScrolls(_ events: [NSEvent]) {
        for event in events { super.scrollWheel(with: event) }
    }

    /// Take over what the grid and the terminal listen to on `other` (this
    /// view replaces it, contract 8).
    func adoptCallbacks(from other: GridTerminalView) {
        onContextMenu = other.onContextMenu
        onSelectionReleased = other.onSelectionReleased
        onUserScroll = other.onUserScroll
    }

    /// Stop holding scrolls and forget the held ones (the terminal goes).
    func dropScrolls() {
        holdsScrolls = false
        heldScrolls = []
    }

    var heldScrollCount: Int { heldScrolls.count }

    // Keys can scroll too (Shift+Page Up, Ghostty's bindings).
    override func keyDown(with event: NSEvent) {
        onUserScroll?()
        super.keyDown(with: event)
    }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.type == .keyDown, window?.firstResponder === self { onUserScroll?() }
        return super.performKeyEquivalent(with: event)
    }

    // MARK: Context menu

    override func rightMouseDown(with event: NSEvent) {
        onContextMenu?(event)
    }

    override func rightMouseUp(with _: NSEvent) {}

    override func menu(for _: NSEvent) -> NSMenu? { nil }

    // MARK: Copy on select

    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            // A Control-click is a right click on macOS, as in the webview.
            swallowRelease = true
            copyArmed = false
            onContextMenu?(event)
            return
        }
        swallowRelease = false
        copyArmed = event.clickCount < 2
        super.mouseDown(with: event)
    }

    override func mouseUp(with event: NSEvent) {
        if swallowRelease {
            swallowRelease = false
            return
        }
        super.mouseUp(with: event)
        guard copyArmed else { return }
        copyArmed = false
        guard event.clickCount < 2 else { return }
        onSelectionReleased?()
    }
}
