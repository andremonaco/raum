import Foundation
import GhosttyKit
import GhosttyTerminal

/// Reading a terminal's text through Ghostty's C API, which the Swift
/// package does not expose beyond the viewport: the whole screen (search
/// counts) and viewport rows (the link under the pointer, where suggested
/// commands show).
///
/// The package keeps the C surface behind `TerminalSurface` private. It is
/// read by reflection, which depends on the pinned package (1.5.2) naming
/// that stored property `surface` and storing a raw pointer in it. Tests
/// check the field's name (`SurfaceReflectionTests`) and, on a real surface,
/// that reading text through the pointer returns what was written
/// (`TerminalBehaviourTests`); every caller copes with nil (no count, no row
/// link) if it ever moves.
@MainActor
enum GhosttyText {
    /// The C surface behind a package surface, nil once freed — and nil
    /// for good if a package update renamed or retyped the field: then
    /// search reports no count (it still highlights and steps), the body
    /// menu's `link` comes only from Ghostty's hovered link, and suggested
    /// commands get no run buttons. Nothing else reads it.
    static func rawSurface(of surface: TerminalSurface) -> ghostty_surface_t? {
        let mirror = Mirror(reflecting: surface)
        guard mirror.children.contains(where: { $0.label == "surface" }) else {
            if !reportedMissingField {
                reportedMissingField = true
                NSLog("RaumTerm: GhosttyTerminal's TerminalSurface has no `surface` field; native search counts and row links are off")
            }
            return nil
        }
        return reflectedPointer(in: surface, label: "surface")
    }

    private static var reportedMissingField = false

    /// The pointer stored in `object`'s property `label` (an optional raw
    /// pointer), or nil.
    nonisolated static func reflectedPointer(in object: Any, label: String) -> UnsafeMutableRawPointer? {
        for child in Mirror(reflecting: object).children where child.label == label {
            return child.value as? UnsafeMutableRawPointer
        }
        return nil
    }

    /// The scrollback and screen as UTF-8: rows separated by `\n`, a
    /// soft-wrapped row joined to the next — the text Ghostty's search runs
    /// over.
    static func screenBytes(_ surface: ghostty_surface_t) -> [UInt8]? {
        let selection = ghostty_selection_s(
            top_left: ghostty_point_s(tag: GHOSTTY_POINT_SCREEN, coord: GHOSTTY_POINT_COORD_TOP_LEFT, x: 0, y: 0),
            bottom_right: ghostty_point_s(
                tag: GHOSTTY_POINT_SCREEN, coord: GHOSTTY_POINT_COORD_BOTTOM_RIGHT, x: 0, y: 0
            ),
            rectangle: false
        )
        return read(surface, selection)
    }

    /// One row of the viewport (0 = top) as text, nil past the last row.
    static func viewportRow(_ surface: ghostty_surface_t, row: Int) -> String? {
        let size = ghostty_surface_size(surface)
        guard size.columns > 0, row >= 0, row < Int(size.rows) else { return nil }
        let selection = ghostty_selection_s(
            top_left: ghostty_point_s(tag: GHOSTTY_POINT_VIEWPORT, coord: GHOSTTY_POINT_COORD_EXACT, x: 0, y: UInt32(row)),
            bottom_right: ghostty_point_s(
                tag: GHOSTTY_POINT_VIEWPORT, coord: GHOSTTY_POINT_COORD_EXACT,
                x: UInt32(size.columns) - 1, y: UInt32(row)
            ),
            rectangle: false
        )
        return read(surface, selection).map { String(decoding: $0, as: UTF8.self) }
    }

    /// Every viewport row as text, top first, and a cell's size in pixels.
    static func viewportRows(_ surface: ghostty_surface_t) -> (rows: [String], cellPixels: CGSize)? {
        let size = ghostty_surface_size(surface)
        guard size.columns > 0, size.rows > 0, size.cell_width_px > 0, size.cell_height_px > 0 else { return nil }
        let rows = (0 ..< Int(size.rows)).map { viewportRow(surface, row: $0) ?? "" }
        return (rows, CGSize(width: Int(size.cell_width_px), height: Int(size.cell_height_px)))
    }

    /// The viewport cell under a point in view coordinates (top-left origin,
    /// points), given the view's backing scale. The grid is inset by
    /// `TerminalPadding.x` on the left; points in the gutters hit no cell.
    static func cell(_ surface: ghostty_surface_t, at point: CGPoint, scale: CGFloat) -> (column: Int, row: Int)? {
        let size = ghostty_surface_size(surface)
        guard size.cell_width_px > 0, size.cell_height_px > 0, point.y >= 0 else { return nil }
        let x = point.x - CGFloat(TerminalPadding.x)
        guard x >= 0 else { return nil }
        let column = Int(x * scale / CGFloat(size.cell_width_px))
        let row = Int(point.y * scale / CGFloat(size.cell_height_px))
        guard column < Int(size.columns), row < Int(size.rows) else { return nil }
        return (column, row)
    }

    private static func read(_ surface: ghostty_surface_t, _ selection: ghostty_selection_s) -> [UInt8]? {
        var out = ghostty_text_s()
        guard ghostty_surface_read_text(surface, selection, &out) else { return nil }
        defer { ghostty_surface_free_text(surface, &out) }
        guard let text = out.text, out.text_len > 0 else { return [] }
        return text.withMemoryRebound(to: UInt8.self, capacity: Int(out.text_len)) {
            Array(UnsafeBufferPointer(start: $0, count: Int(out.text_len)))
        }
    }
}
