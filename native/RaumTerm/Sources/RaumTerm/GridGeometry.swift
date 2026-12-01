import CoreGraphics
import Foundation

/// Pure geometry of the native grid. No AppKit: everything here is unit-tested.
///
/// Rectangles are top-left origin (the web's) unless a name says otherwise;
/// `flip` converts to AppKit's bottom-left origin at the last moment.
enum GridGeometry {
    /// Layout units span 0…10000 on both axes of the grid's bounds.
    static let layoutUnit = 10_000.0

    /// A layout-unit rectangle mapped onto a grid of `size` points.
    static func project(_ rect: LayoutRect, onto size: CGSize) -> CGRect {
        CGRect(
            x: rect.x / layoutUnit * size.width,
            y: rect.y / layoutUnit * size.height,
            width: rect.w / layoutUnit * size.width,
            height: rect.h / layoutUnit * size.height
        )
    }

    /// A pane's frame inside the grid (`.leaf-frame`): its layout rect mapped
    /// onto the grid and inset by `gap / 2` on every side. The maximized pane
    /// (`.pane-maximized`) fills the grid exactly, with no inset.
    static func paneFrame(
        _ rect: LayoutRect,
        gridSize: CGSize,
        gap: Double,
        maximized: Bool
    ) -> CGRect {
        if maximized { return CGRect(origin: .zero, size: gridSize) }
        let projected = project(rect, onto: gridSize)
        let inset = max(0, gap) / 2
        return CGRect(
            x: projected.minX + inset,
            y: projected.minY + inset,
            width: max(0, projected.width - 2 * inset),
            height: max(0, projected.height - 2 * inset)
        )
    }

    /// Inside the 1 px frame border, in frame coordinates: what header and
    /// body are clipped to.
    static func clipRect(frameSize size: CGSize) -> CGRect {
        CGRect(x: 1, y: 1, width: max(0, size.width - 2), height: max(0, size.height - 2))
    }

    /// The header strip in frame coordinates: from below the frame's top
    /// border down to the body. Includes the header's 1 px bottom hairline.
    static func headerRect(frameSize size: CGSize, headerHeight: Double) -> CGRect {
        let height = min(max(0, headerHeight - 1), max(0, size.height - 2))
        return CGRect(x: 1, y: 1, width: max(0, size.width - 2), height: height)
    }

    /// The body in frame coordinates: the frame inset by 1 px left, right and
    /// bottom and `headerHeight` on top.
    static func bodyRect(frameSize size: CGSize, headerHeight: Double) -> CGRect {
        let top = min(max(0, headerHeight), size.height)
        return CGRect(
            x: 1,
            y: top,
            width: max(0, size.width - 2),
            height: max(0, size.height - top - 1)
        )
    }

    /// `rect` moved into the coordinates of a child whose frame is `origin`.
    static func relative(_ rect: CGRect, to origin: CGRect) -> CGRect {
        rect.offsetBy(dx: -origin.minX, dy: -origin.minY)
    }

    /// A divider's hit area in grid points (no gap inset).
    static func dividerFrame(_ rect: LayoutRect, gridSize: CGSize) -> CGRect {
        project(rect, onto: gridSize)
    }

    /// Top-left ↔ bottom-left origin inside a container of `height`.
    static func flip(_ rect: CGRect, height: CGFloat) -> CGRect {
        CGRect(x: rect.minX, y: height - rect.maxY, width: rect.width, height: rect.height)
    }

    /// Edges rounded to the device pixel grid, so 1 px borders stay sharp.
    static func snap(_ rect: CGRect, scale: CGFloat) -> CGRect {
        guard scale > 0 else { return rect }
        func round(_ value: CGFloat) -> CGFloat { (value * scale).rounded() / scale }
        let minX = round(rect.minX), minY = round(rect.minY)
        let maxX = round(rect.maxX), maxY = round(rect.maxY)
        return CGRect(x: minX, y: minY, width: max(0, maxX - minX), height: max(0, maxY - minY))
    }

    /// A pointer movement of `delta` points along a grid axis of `extent`
    /// points, in layout units.
    static func layoutUnits(fromPoints delta: Double, extent: Double) -> Double {
        guard extent > 0 else { return 0 }
        return delta / extent * layoutUnit
    }

    /// The divider position a drag reports: the divider's center along its
    /// axis when the drag began, moved by the pointer, clamped to the grid.
    static func dividerPosition(
        startRect: LayoutRect,
        orientation: DividerOrientation,
        pointerDelta: Double,
        gridExtent: Double
    ) -> Double {
        let start = orientation == .vertical
            ? startRect.x + startRect.w / 2
            : startRect.y + startRect.h / 2
        let moved = start + layoutUnits(fromPoints: pointerDelta, extent: gridExtent)
        return min(max(moved, 0), layoutUnit)
    }

    /// Linear interpolation between two rectangles.
    static func interpolate(_ from: CGRect, _ to: CGRect, _ progress: Double) -> CGRect {
        let t = CGFloat(progress)
        return CGRect(
            x: from.minX + (to.minX - from.minX) * t,
            y: from.minY + (to.minY - from.minY) * t,
            width: from.width + (to.width - from.width) * t,
            height: from.height + (to.height - from.height) * t
        )
    }
}

// MARK: - Header

/// Where everything in a pane header goes, in header coordinates (top-left).
/// Mirrors `pane-header.tsx`: a left strip (`pl-1.5 gap-1.5`) of tabs and the
/// `+`, then a right cluster (`px-1.5 gap-1`) of the hidden-completion dot,
/// the review button (wave 3, when the pane is reviewable) and the minimize,
/// maximize and close buttons, all vertically centered above the 1 px
/// hairline.
struct HeaderLayout: Equatable {
    /// The scrolling tab strip; tabs and `+` are in strip-content coordinates.
    var strip: CGRect
    var tabs: [CGRect]
    var plus: CGRect
    /// Width of the strip's content; wider than `strip` when tabs overflow.
    var contentWidth: CGFloat
    var dot: CGRect?
    /// The review button, right before minimize; nil when not shown.
    var review: CGRect?
    var minimize: CGRect
    var maximize: CGRect
    var close: CGRect

    static let tabHeight: CGFloat = 22
    static let tabBasis: CGFloat = 180
    static let tabMinWidth: CGFloat = 120
    static let tabMaxWidth: CGFloat = 300
    static let plusSize: CGFloat = 22
    static let buttonSize: CGFloat = 16
    static let dotSize: CGFloat = 6
    static let stripPadding: CGFloat = 6 // pl-1.5
    static let stripGap: CGFloat = 6 // gap-1.5
    static let clusterPadding: CGFloat = 6 // px-1.5
    static let clusterGap: CGFloat = 4 // gap-1
    static let dotMargin: CGFloat = 2 // mr-0.5

    /// - Parameters:
    ///   - size: the header strip (including its bottom hairline).
    ///   - tabCount: tabs in the pane.
    ///   - showsDot: a non-active tab has an unacknowledged completion.
    ///   - showsReview: the pane is reviewable (contract 5).
    static func compute(size: CGSize, tabCount: Int, showsDot: Bool, showsReview: Bool = false) -> HeaderLayout {
        let contentHeight = max(0, size.height - 1)
        func centered(_ height: CGFloat) -> CGFloat { (contentHeight - height) / 2 }

        // Right cluster, laid out from the right edge.
        var x = size.width - clusterPadding - buttonSize
        let close = CGRect(x: x, y: centered(buttonSize), width: buttonSize, height: buttonSize)
        x -= clusterGap + buttonSize
        let maximize = CGRect(x: x, y: centered(buttonSize), width: buttonSize, height: buttonSize)
        x -= clusterGap + buttonSize
        let minimize = CGRect(x: x, y: centered(buttonSize), width: buttonSize, height: buttonSize)
        var clusterStart = minimize.minX
        var review: CGRect?
        if showsReview {
            let button = CGRect(
                x: minimize.minX - clusterGap - buttonSize, y: centered(buttonSize),
                width: buttonSize, height: buttonSize)
            review = button
            clusterStart = button.minX
        }
        var dot: CGRect?
        if showsDot {
            let dotX = clusterStart - clusterGap - dotMargin - dotSize
            dot = CGRect(x: dotX, y: centered(dotSize), width: dotSize, height: dotSize)
            clusterStart = dotX
        }
        clusterStart -= clusterPadding

        // Left strip: flex-1, tabs grow from a 180 px basis between 120 and 300.
        let stripWidth = max(0, clusterStart)
        let count = max(0, tabCount)
        let free = stripWidth - stripPadding - plusSize - stripGap * CGFloat(count)
        let tabWidth: CGFloat = count == 0
            ? 0
            : min(max(free / CGFloat(count), tabMinWidth), tabMaxWidth)
        var tabs: [CGRect] = []
        var cursor = stripPadding
        for _ in 0 ..< count {
            tabs.append(CGRect(x: cursor, y: centered(tabHeight), width: tabWidth, height: tabHeight))
            cursor += tabWidth + stripGap
        }
        let plus = CGRect(x: cursor, y: centered(plusSize), width: plusSize, height: plusSize)
        return HeaderLayout(
            strip: CGRect(x: 0, y: 0, width: stripWidth, height: contentHeight),
            tabs: tabs,
            plus: plus,
            contentWidth: plus.maxX,
            dot: dot,
            review: review,
            minimize: minimize,
            maximize: maximize,
            close: close
        )
    }
}

extension HeaderLayout {
    /// Every rectangle on the device pixel grid, so chips, glyphs and text
    /// land on whole pixels the way the browser paints them.
    func snapped(scale: CGFloat) -> HeaderLayout {
        func snap(_ rect: CGRect) -> CGRect { GridGeometry.snap(rect, scale: scale) }
        var copy = self
        copy.strip = snap(strip)
        copy.tabs = tabs.map(snap)
        copy.plus = snap(plus)
        copy.contentWidth = copy.plus.maxX
        copy.dot = dot.map(snap)
        copy.review = review.map(snap)
        copy.minimize = snap(minimize)
        copy.maximize = snap(maximize)
        copy.close = snap(close)
        return copy
    }
}

/// Inside one tab (`tab-item.tsx`: `px-2.5 gap-1.5`, a 12 px kind glyph, the
/// label as `flex-1 truncate`, and a 14 px close button pushed right).
struct TabLayout: Equatable {
    var icon: CGRect?
    var label: CGRect
    var close: CGRect?

    static let padding: CGFloat = 10
    static let gap: CGFloat = 6
    static let iconSize: CGFloat = 12
    static let closeSize: CGFloat = 14

    static func compute(size: CGSize, hasIcon: Bool, showsClose: Bool) -> TabLayout {
        var left = padding
        var icon: CGRect?
        if hasIcon {
            icon = CGRect(
                x: left, y: (size.height - iconSize) / 2, width: iconSize, height: iconSize)
            left += iconSize + gap
        }
        var right = size.width - padding
        var close: CGRect?
        if showsClose {
            let closeX = right - closeSize
            close = CGRect(
                x: closeX, y: (size.height - closeSize) / 2, width: closeSize, height: closeSize)
            right = closeX - gap
        }
        let label = CGRect(x: left, y: 0, width: max(0, right - left), height: size.height)
        return TabLayout(icon: icon, label: label, close: close)
    }
}

// MARK: - Divider grip

enum DividerGrip {
    /// The grip line inside a divider's hit area (`.pane-divider::before`): a
    /// 1.5 px line, 28 px long and centered at rest, 6 %…94 % of the divider's
    /// length when hovered or dragged.
    static func rect(in size: CGSize, orientation: DividerOrientation, expanded: Bool) -> CGRect {
        let thickness: CGFloat = 1.5
        switch orientation {
        case .vertical:
            let length = expanded ? size.height * 0.88 : min(28, size.height)
            return CGRect(
                x: size.width / 2 - thickness / 2,
                y: (size.height - length) / 2,
                width: thickness,
                height: length
            )
        case .horizontal:
            let length = expanded ? size.width * 0.88 : min(28, size.width)
            return CGRect(
                x: (size.width - length) / 2,
                y: size.height / 2 - thickness / 2,
                width: length,
                height: thickness
            )
        }
    }
}
