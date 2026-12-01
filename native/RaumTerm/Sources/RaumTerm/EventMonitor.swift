import AppKit

// A native view is a different responder from the webview, so what the web UI
// handles — raum's shortcuts, double-click to maximize — never reaches it while
// a native terminal has the keyboard or the pointer. One local event monitor
// hands exactly those events back, for the per-pane terminals and for the
// grid, and lets everything else through to Ghostty.

/// Command chords the terminal keeps for itself: clipboard, select-all, and
/// the macOS line-editing keys Ghostty binds (start/end of line, delete line).
let terminalOwnedCommandKeys: Set<String> = ["c", "v", "a"]
let terminalOwnedCommandKeyCodes: Set<UInt16> = [
    123, 124, // left, right
    51, // backspace
]

/// DOM `code` for a key, so the web keymap can match it layout-independently.
func domCode(for event: NSEvent) -> String {
    switch event.keyCode {
    case 123: return "ArrowLeft"
    case 124: return "ArrowRight"
    case 125: return "ArrowDown"
    case 126: return "ArrowUp"
    case 36: return "Enter"
    case 48: return "Tab"
    case 49: return "Space"
    case 51: return "Backspace"
    case 53: return "Escape"
    default: break
    }
    guard let character = event.charactersIgnoringModifiers?.lowercased().unicodeScalars.first
    else { return "" }
    if CharacterSet.lowercaseLetters.contains(character), character.isASCII {
        return "Key" + String(character).uppercased()
    }
    if CharacterSet.decimalDigits.contains(character), character.isASCII {
        return "Digit" + String(character)
    }
    return ""
}

func domKey(for event: NSEvent) -> String {
    switch event.keyCode {
    case 123: return "ArrowLeft"
    case 124: return "ArrowRight"
    case 125: return "ArrowDown"
    case 126: return "ArrowUp"
    case 36: return "Enter"
    case 48: return "Tab"
    case 49: return " "
    case 51: return "Backspace"
    case 53: return "Escape"
    default: return event.charactersIgnoringModifiers ?? ""
    }
}

/// The `key` event payload both APIs send for a Command chord.
func keyPayload(for event: NSEvent) -> [String: Any] {
    [
        "type": "key",
        "key": domKey(for: event),
        "code": domCode(for: event),
        "meta": true,
        "shift": event.modifierFlags.contains(.shift),
        "alt": event.modifierFlags.contains(.option),
        "ctrl": event.modifierFlags.contains(.control),
    ]
}

/// True for a Command chord the terminal keeps (copy, paste, line editing).
func isTerminalOwnedChord(_ event: NSEvent) -> Bool {
    let plainCommand = event.modifierFlags.intersection([.shift, .option, .control]).isEmpty
    let character = event.charactersIgnoringModifiers?.lowercased() ?? ""
    return plainCommand
        && (terminalOwnedCommandKeys.contains(character)
            || terminalOwnedCommandKeyCodes.contains(event.keyCode))
}

@MainActor private var eventMonitor: Any?

/// The view under the pointer for `event`, as the window would dispatch it.
@MainActor
func viewUnderPointer(_ event: NSEvent) -> NSView? {
    guard let content = event.window?.contentView else { return nil }
    let point = content.superview?.convert(event.locationInWindow, from: nil)
        ?? event.locationInWindow
    return content.hitTest(point)
}

@MainActor
func installEventMonitor() {
    guard eventMonitor == nil else { return }
    eventMonitor = NSEvent.addLocalMonitorForEvents(
        matching: [.keyDown, .leftMouseDown, .rightMouseDown]
    ) { event in
        // Local monitors run on the main thread; NSEvent is not Sendable.
        let incoming = UncheckedBox(event)
        return MainActor.assumeIsolated {
            UncheckedBox(handleMonitoredEvent(incoming.value))
        }.value
    }
}

@MainActor
private func handleMonitoredEvent(_ event: NSEvent) -> NSEvent? {
    switch event.type {
    case .keyDown:
        // Escape cancels a grid drag and goes nowhere else.
        if event.keyCode == 53, let grid = GridRuntime.grid, grid.window === event.window, grid.isDragging {
            grid.cancelDrag()
            return nil
        }
        guard event.modifierFlags.contains(.command) else { return event }
        let responder = event.window?.firstResponder as? NSView
        if let grid = GridRuntime.grid, grid.ownsTerminal(containing: responder) {
            if isTerminalOwnedChord(event) { return event }
            GridRuntime.emit(.key(keyPayload(for: event)))
            return nil
        }
        guard let id = paneID(containing: responder) else { return event }
        if isTerminalOwnedChord(event) { return event }
        emit(id, keyPayload(for: event))
        return nil
    case .leftMouseDown, .rightMouseDown:
        let hit = viewUnderPointer(event)
        if let grid = GridRuntime.grid, grid.window === event.window,
           let consumed = grid.handlePointerDown(event, hit: hit)
        {
            return consumed ? nil : event
        }
        guard event.type == .leftMouseDown, event.clickCount == 2,
              let id = paneID(containing: hit)
        else { return event }
        emit(id, ["type": "dblclick"])
        return nil
    default:
        return event
    }
}
