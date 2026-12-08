import CoreGraphics
@testable import RaumTerm

// Derived views of the grid's pure types that only the tests ask for.

extension PaneElevation {
    /// Whether the state is one a pane can be in with no drag and no
    /// animation going on.
    var isResting: Bool {
        switch self {
        case .rest, .focused, .unread, .waiting, .fileDrop: true
        case .shrunk, .lifted, .snapped, .zoom: false
        }
    }
}

extension PaneLook {
    /// Every color the look paints.
    var colors: [RGBA] { shadows.map(\.color) + (pulse ?? []).map(\.color) + rings.map(\.color) }
}

extension CenteredScale {
    /// The scaled rectangle of a `size` frame at the origin.
    func apply(to size: CGSize) -> CGRect {
        CGRect(x: tx, y: ty, width: size.width * scale, height: size.height * scale)
    }
}

extension DragCardLayout {
    /// The logo itself, as the drag card's icon view draws it: its view box
    /// aspect-fit inside `iconBox` (`preserveAspectRatio="xMidYMid meet"`).
    static func glyphRect(viewBox: CGSize, body: CGSize) -> CGRect {
        GlyphFit.aspectFit(viewBox, in: iconBox(body: body))
    }
}
