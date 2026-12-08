import AppKit

// Files dragged from Finder over the grid (contracts 7 and 9).
//
// AppKit picks a drag's destination with its own lookup, not `hitTest`: the
// frontmost view under the pointer that registered for the dragged types.
// The grid's root view registers for file URLs, so every file drag inside the
// grid's bounds is the grid's — headers, gutters and see-through bodies
// included — and the webview underneath never sees one there. The grid
// decides per point what a drop would do:
//
// - over a shown pane (header or body) whose active tab has a native
//   terminal, and not a spotlight pane: the drop goes to that tab
//   (`file-drop`); a harness pane wears the file-drop look while the files
//   hover it (shells take drops without it, as on the web);
// - anywhere else — gutters, a pane whose active tab has no
//   terminal yet, a spotlight pane, web UI drawn over the grid — the drag is
//   refused (no-drop cursor) and nothing is sent;
// - and everywhere while a native text field in the grid is being edited (a
//   tab rename): a drop must never land in the label, and the rename field's
//   own editor refuses files too (`RenameFieldEditor`).
//
// Panes are hit where they are drawn, not where they are going: during a
// maximize or a reflow a drop goes to the pane under the pointer as shown.
//
// Promised files (Photos, Mail: the file is written only once a drop asks for
// it) are the grid's too, and always refused: otherwise they would reach the
// webview, which would show a copy cursor and drop nothing. Taking them would
// mean choosing where the files live and for how long, and waiting for them
// to be written after the drop.
extension GridView {
    /// The drags the grid is the destination of: file URLs (taken where a
    /// pane would take them) and file promises (refused).
    static let fileDragTypes: [NSPasteboard.PasteboardType] =
        [.fileURL] + NSFilePromiseReceiver.readableDraggedTypes.map { NSPasteboard.PasteboardType($0) }

    /// Absolute paths of the files on a drag's pasteboard.
    static func filePaths(on pasteboard: NSPasteboard) -> [String] {
        let urls = pasteboard.readObjects(
            forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]
        ) as? [URL] ?? []
        return urls.filter(\.isFileURL).map(\.path)
    }

    /// Whether a drag carries files: file URLs or promised files.
    static func isFileDrag(_ info: NSDraggingInfo) -> Bool {
        let pasteboard = info.draggingPasteboard
        let promises = Set(NSFilePromiseReceiver.readableDraggedTypes)
        return pasteboard.canReadObject(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true])
            || (pasteboard.types ?? []).contains { promises.contains($0.rawValue) }
    }

    /// Whether a native text field in the grid is being edited (a tab
    /// rename): its field editor, or a text view of the grid's, has the
    /// keyboard.
    var isEditingText: Bool {
        guard let text = window?.firstResponder as? NSTextView else { return false }
        let owner = text.isFieldEditor ? text.delegate as? NSView : text
        return owner?.isDescendant(of: self) ?? false
    }

    /// The pane a file drop at `local` (this view's coordinates) would go
    /// to, or nil when it would be refused.
    func fileDropTarget(at local: CGPoint, now: CFTimeInterval = CACurrentMediaTime()) -> GridPaneView? {
        guard !isEditingText, !isUnderOverlay(local) else { return nil }
        let candidates = panes.values
            .filter {
                $0.shown && !$0.isHidden && $0.alphaValue > 0.5 && !$0.fadingOut
                    && $0.drawnFrame(at: now).contains(local)
            }
            .sorted { $0.zRank > $1.zRank }
        guard let pane = candidates.first, !pane.model.spotlight,
              let session = pane.nativeSessionId, terminal(for: session) != nil
        else { return nil }
        return pane
    }

    /// Follow a file drag to `local`: the pane it would land on wears the
    /// file-drop look (harness panes only), every other pane drops it. The
    /// operation to show.
    func fileDragMoved(to local: CGPoint?, carriesFiles: Bool) -> NSDragOperation {
        let target = carriesFiles ? local.flatMap { fileDropTarget(at: $0) } : nil
        var changed = false
        for pane in panes.values {
            let lit = pane === target && TerminalKind(pane.model.kind).isAgent
            if lit != pane.fileDragHover {
                pane.setFileDragHover(lit)
                changed = true
            }
        }
        // The lit pane is raised above the rest, so its glow is not covered.
        if changed { restackNow() }
        return target == nil ? [] : .copy
    }

    /// The files were dropped at `local`: report them to the pane's active
    /// tab. False when the drop is refused.
    func filesDropped(at local: CGPoint, paths: [String]) -> Bool {
        let target = fileDropTarget(at: local)
        _ = fileDragMoved(to: nil, carriesFiles: false)
        guard let target, !paths.isEmpty else { return false }
        emit(.fileDrop(pane: target.paneId, tab: target.model.activeTab?.id, paths: paths))
        return true
    }

    private func carriesFiles(_ sender: NSDraggingInfo) -> Bool {
        sender.draggingPasteboard.canReadObject(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true])
    }

    private func local(_ sender: NSDraggingInfo) -> CGPoint {
        convert(sender.draggingLocation, from: nil)
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        fileDragMoved(to: local(sender), carriesFiles: carriesFiles(sender))
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        fileDragMoved(to: local(sender), carriesFiles: carriesFiles(sender))
    }

    override func draggingExited(_: NSDraggingInfo?) {
        _ = fileDragMoved(to: nil, carriesFiles: false)
    }

    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
        carriesFiles(sender) && fileDropTarget(at: local(sender)) != nil
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        filesDropped(at: local(sender), paths: GridView.filePaths(on: sender.draggingPasteboard))
    }

    override func concludeDragOperation(_: NSDraggingInfo?) {
        _ = fileDragMoved(to: nil, carriesFiles: false)
    }

    override func draggingEnded(_: NSDraggingInfo) {
        _ = fileDragMoved(to: nil, carriesFiles: false)
    }
}
