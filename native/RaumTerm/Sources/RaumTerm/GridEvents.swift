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
    /// A right click on a pane's header or native body (contract 7 adds
    /// `area`, and for the body `hasSelection` and `link`).
    case contextMenu(pane: String, tab: String?, x: Double, y: Double, area: ContextMenuArea = .header)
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
    /// The header's link button: copy that tab's session reference.
    case paneReference(pane: String, tab: String?)
    /// A suggested command's run button in the terminal was pressed
    /// (contract 10): `index` is the command's in that tab's `commands`;
    /// `menu`: a right-click, for the menu of where to run it whatever the
    /// user chose before; `x`, `y` (window CSS pixels) is where that menu
    /// opens, under the button.
    case commandPress(pane: String, tab: String, index: Int, menu: Bool, x: Double, y: Double)
    /// The drag look turned on or off: the grid shrinks every pane but the
    /// dragged one; the web times its answers by it and shrinks what it
    /// draws under see-through bodies with them.
    case dragActive(active: Bool, kind: DragKind, source: String, tab: String?)
    // Contract 7 (wave 6).
    /// The answer to `raum_grid_search`, and any later change of it:
    /// `index` is the selected match (0 = newest), -1 when none is. `query`
    /// is the search it describes, as the call passed it (contract 9): ""
    /// for the answer to a call that ended the search, the running search's
    /// for a recount, the ended search's when its terminal goes.
    case searchResult(sessionId: String, query: String, total: Int, index: Int)
    /// A terminal's viewport left (`true`) or returned to (`false`) the
    /// bottom.
    case scrollState(sessionId: String, scrolledUp: Bool)
    /// Files dropped on a native body: absolute paths, nothing inserted.
    case fileDrop(pane: String, tab: String?, paths: [String])
    // Contract 8 (wave 6b).
    /// The user scrolled to the top of what a terminal holds: Rust seeds it
    /// again with deeper history (handled in Rust, not forwarded to the web).
    /// `rows`: the scrollback rows the terminal holds above its screen;
    /// `maxRows`: the most history rows a seed into it can carry at its
    /// width (the deepest surface, less screen and headroom).
    case historyRequest(sessionId: String, rows: UInt64, maxRows: Int)
    /// A terminal on a deep surface sat at the bottom for a while: Rust may
    /// seed it at base depth again, which shrinks it back.
    case historyRelease(sessionId: String)
    // Contract 9 (phase 2).
    /// Ghostty did not build a session's terminal surface (`failure`: the
    /// pane shows nothing; retried), or built it after failures (nil).
    case terminalSurface(sessionId: String, failure: SurfaceFailure?)

    /// Where a right click landed.
    enum ContextMenuArea: Equatable {
        case header
        /// The native body: whether its terminal has a selection, and the
        /// link under the pointer.
        case body(hasSelection: Bool, link: String?)
    }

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
        case let .contextMenu(pane, tab, x, y, area):
            var payload: [String: Any] = [
                "type": "context-menu", "pane": pane, "tab": tab ?? NSNull(), "x": x, "y": y,
            ]
            switch area {
            case .header:
                payload["area"] = "header"
            case let .body(hasSelection, link):
                payload["area"] = "body"
                payload["hasSelection"] = hasSelection
                payload["link"] = link ?? NSNull()
            }
            return payload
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
        case let .paneReference(pane, tab):
            return ["type": "pane-reference", "pane": pane, "tab": tab ?? NSNull()]
        case let .commandPress(pane, tab, index, menu, x, y):
            return [
                "type": "command-press", "pane": pane, "tab": tab, "index": index, "menu": menu, "x": x, "y": y,
            ]
        case let .dragActive(active, kind, source, tab):
            var payload: [String: Any] = [
                "type": "drag-active", "active": active, "kind": kind.rawValue, "source": source,
            ]
            if kind == .tab { payload["tab"] = tab ?? NSNull() }
            return payload
        case let .searchResult(sessionId, query, total, index):
            return [
                "type": "search-result", "sessionId": sessionId, "query": query, "total": total, "index": index,
            ]
        case let .scrollState(sessionId, scrolledUp):
            return ["type": "scroll-state", "sessionId": sessionId, "scrolledUp": scrolledUp]
        case let .fileDrop(pane, tab, paths):
            return ["type": "file-drop", "pane": pane, "tab": tab ?? NSNull(), "paths": paths]
        case let .historyRequest(sessionId, rows, maxRows):
            return ["type": "history-request", "sessionId": sessionId, "rows": rows, "maxRows": maxRows]
        case let .historyRelease(sessionId):
            return ["type": "history-release", "sessionId": sessionId]
        case let .terminalSurface(sessionId, failure?):
            return [
                "type": "terminal-surface", "sessionId": sessionId, "state": "failed",
                "attempt": failure.attempt, "retryInMs": failure.retryInMs,
                "reason": failure.reason, "detail": failure.detail ?? NSNull(),
            ]
        case let .terminalSurface(sessionId, nil):
            return ["type": "terminal-surface", "sessionId": sessionId, "state": "ready"]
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
