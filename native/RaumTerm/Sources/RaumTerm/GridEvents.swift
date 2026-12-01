import Foundation

/// Contract 3 of `native/PLAN.md`: what the grid tells Rust and the web UI.
enum GridEvent {
    case focus(pane: String, tab: String?)
    case tabSelect(pane: String, tab: String)
    case tabClose(pane: String, tab: String)
    case tabNew(pane: String)
    case paneMinimize(pane: String)
    case paneMaximizeToggle(pane: String)
    case paneClose(pane: String)
    case dividerMove(path: [Int], index: Int, position: Double)
    case dividerReset(path: [Int], index: Int)
    /// A Command chord for the web keymap; payload built by `keyPayload`.
    case key([String: Any])
    case contextMenu(pane: String, tab: String?, x: Double, y: Double)
    case input(sessionId: String, bytes: Data)
    case resize(sessionId: String, cols: Int, rows: Int)
    // Contract 4 (wave 2).
    /// A pane dropped on a zone of `target`, or of the grid's edge (`nil`).
    case paneDrop(source: String, target: String?, zone: DropZone)
    /// A tab moved within its strip (`toPane == fromPane`) or into another
    /// pane's strip, landing at `toIndex` there.
    case tabMove(tab: String, fromPane: String, toPane: String, toIndex: Int)
    /// A tab pulled out into a pane of its own, placed like a `paneDrop`.
    case tabDetach(tab: String, fromPane: String, target: String?, zone: DropZone)
    /// A tab's label edited in place; empty clears it.
    case tabRename(pane: String, tab: String, label: String)
    // Contract 5 (wave 3).
    /// A drag settled on a landing (`zone` set) or left it (`zone` nil): the
    /// web previews it or restores the real layout. `tab` is set for a tab
    /// drag; `source` is the dragged pane, or the dragged tab's pane.
    case dragHover(kind: DragKind, source: String, tab: String?, target: String?, zone: DropZone?)
    /// A pane drag, or a tab drag that previewed, ended. `committed`: the
    /// drop event follows.
    case dragEnd(committed: Bool)
    /// The header's review button: review that tab's session.
    case paneReview(pane: String, tab: String?)
    /// The drag look (`.dnd-active`) turned on or off: the grid shrinks every
    /// pane but the dragged one, and the web's surfaces under web bodies must
    /// shrink with them.
    case dragActive(active: Bool, kind: DragKind, source: String, tab: String?)

    /// What a `drag-hover` moves.
    enum DragKind: String {
        case pane, tab
    }

    var payload: [String: Any] {
        switch self {
        case let .focus(pane, tab):
            return ["type": "focus", "pane": pane, "tab": tab ?? NSNull()]
        case let .tabSelect(pane, tab):
            return ["type": "tab-select", "pane": pane, "tab": tab]
        case let .tabClose(pane, tab):
            return ["type": "tab-close", "pane": pane, "tab": tab]
        case let .tabNew(pane):
            return ["type": "tab-new", "pane": pane]
        case let .paneMinimize(pane):
            return ["type": "pane-minimize", "pane": pane]
        case let .paneMaximizeToggle(pane):
            return ["type": "pane-maximize-toggle", "pane": pane]
        case let .paneClose(pane):
            return ["type": "pane-close", "pane": pane]
        case let .dividerMove(path, index, position):
            return ["type": "divider-move", "path": path, "index": index, "position": position]
        case let .dividerReset(path, index):
            return ["type": "divider-reset", "path": path, "index": index]
        case let .key(payload):
            var key = payload
            key["type"] = "key"
            return key
        case let .contextMenu(pane, tab, x, y):
            return ["type": "context-menu", "pane": pane, "tab": tab ?? NSNull(), "x": x, "y": y]
        case let .input(sessionId, bytes):
            return ["type": "input", "sessionId": sessionId, "base64": bytes.base64EncodedString()]
        case let .resize(sessionId, cols, rows):
            return ["type": "resize", "sessionId": sessionId, "cols": cols, "rows": rows]
        case let .paneDrop(source, target, zone):
            return ["type": "pane-drop", "source": source, "target": target ?? NSNull(), "zone": zone.rawValue]
        case let .tabMove(tab, fromPane, toPane, toIndex):
            return [
                "type": "tab-move", "tab": tab, "fromPane": fromPane, "toPane": toPane, "toIndex": toIndex,
            ]
        case let .tabDetach(tab, fromPane, target, zone):
            return [
                "type": "tab-detach", "tab": tab, "fromPane": fromPane,
                "target": target ?? NSNull(), "zone": zone.rawValue,
            ]
        case let .tabRename(pane, tab, label):
            return ["type": "tab-rename", "pane": pane, "tab": tab, "label": label]
        case let .dragHover(kind, source, tab, target, zone):
            var payload: [String: Any] = [
                "type": "drag-hover", "kind": kind.rawValue, "source": source,
                "target": target ?? NSNull(), "zone": zone?.rawValue ?? NSNull(),
            ]
            if kind == .tab { payload["tab"] = tab ?? NSNull() }
            return payload
        case let .dragEnd(committed):
            return ["type": "drag-end", "committed": committed]
        case let .paneReview(pane, tab):
            return ["type": "pane-review", "pane": pane, "tab": tab ?? NSNull()]
        case let .dragActive(active, kind, source, tab):
            var payload: [String: Any] = [
                "type": "drag-active", "active": active, "kind": kind.rawValue, "source": source,
            ]
            if kind == .tab { payload["tab"] = tab ?? NSNull() }
            return payload
        }
    }

    /// The event as one JSON object, or nil if it cannot be encoded.
    var json: String? {
        guard JSONSerialization.isValidJSONObject(payload),
              let data = try? JSONSerialization.data(withJSONObject: payload, options: [.sortedKeys])
        else { return nil }
        return String(data: data, encoding: .utf8)
    }
}
