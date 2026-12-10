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
    /// (`.pane-maximized`) takes the whole grid but stays a floating card: the
    /// same `gap / 2` inset, radius, edge and shadow as any other pane.
    static func paneFrame(
        _ rect: LayoutRect,
        gridSize: CGSize,
        gap: Double,
        maximized: Bool
    ) -> CGRect {
        let full = LayoutRect(x: 0, y: 0, w: layoutUnit, h: layoutUnit)
        let projected = project(maximized ? full : rect, onto: gridSize)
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
    /// border down to the body (`h-8`).
    static func headerRect(frameSize size: CGSize, headerHeight: Double) -> CGRect {
        let height = min(max(0, headerHeight - 1), max(0, size.height - 2))
        return CGRect(x: 1, y: 1, width: max(0, size.width - 2), height: height)
    }

    /// The body in frame coordinates: the frame inset by `inset` left, right
    /// and bottom and `headerHeight` on top. The terminal's body sits at
    /// `bodyInset` (1: `.terminal-surface-body` right inside the frame's 1 px
    /// border, contract 6), as does the chrome body under the header (the
    /// mock card, the review tint).
    static func bodyRect(frameSize size: CGSize, headerHeight: Double, inset: Double = 1) -> CGRect {
        let top = min(max(0, headerHeight), size.height)
        let side = CGFloat(max(0, inset))
        return CGRect(
            x: side,
            y: top,
            width: max(0, size.width - 2 * side),
            height: max(0, size.height - top - side)
        )
    }

    /// `rect` moved into the coordinates of a child whose frame is `origin`.
    static func relative(_ rect: CGRect, to origin: CGRect) -> CGRect {
        rect.offsetBy(dx: -origin.minX, dy: -origin.minY)
    }

    /// How far a resize handle reaches into a pane from its border, in points.
    static let dividerReach: CGFloat = 2

    /// This pane's half of the handle that moves `divider`: from the middle
    /// of the gutter along the pane's edge to `dividerReach` inside the pane.
    /// It runs on to the middle of the gutters at its ends, but not into the
    /// gutter around the grid, which belongs to the web.
    static func dividerEdge(
        _ divider: GridDivider, pane: LayoutRect, frame: CGRect,
        gridSize: CGSize, gap: Double, scale: CGFloat
    ) -> CGRect? {
        let vertical = divider.orientation == .vertical
        let near = vertical ? pane.x : pane.y
        let far = near + (vertical ? pane.w : pane.h)
        // The web rounds the pane's origin and size to whole layout units,
        // then rounds the divider's rectangle to hundredths for the snapshot.
        let tolerance = 1.01
        let leading = abs(near - divider.position) <= tolerance
        guard leading || abs(far - divider.position) <= tolerance else { return nil }

        let half = CGFloat(max(0, gap)) / 2
        let span = project(divider.rect, onto: gridSize)
        let extent = vertical ? gridSize.height : gridSize.width
        let spanStart = vertical ? span.minY : span.minX
        let spanEnd = vertical ? span.maxY : span.maxX
        let frameStart = vertical ? frame.minY : frame.minX
        let frameEnd = vertical ? frame.maxY : frame.maxX
        let start = max(spanStart <= 0.5 ? half : spanStart, frameStart - half)
        let end = min(spanEnd >= extent - 0.5 ? extent - half : spanEnd, frameEnd + half)
        let reach = min(dividerReach, (vertical ? frame.width : frame.height) / 2)
        guard end > start, reach > 0 else { return nil }
        let thickness = half + reach
        let across = if vertical {
            leading ? frame.minX - half : frame.maxX - reach
        } else {
            leading ? frame.minY - half : frame.maxY - reach
        }
        let edge = vertical
            ? CGRect(x: across, y: start, width: thickness, height: end - start)
            : CGRect(x: start, y: across, width: end - start, height: thickness)
        let snapped = snap(edge, scale: scale)
        return snapped.isEmpty ? nil : snapped
    }

    /// Where splits of both orientations meet: one handle there moves all of
    /// them, in any direction. `x` and `y` are in layout units.
    struct DividerJunction: Equatable {
        var x: Double
        var y: Double
        var dividers: [GridDivider]

        var id: String { "+" + dividers.map(\.id).sorted().joined(separator: "+") }
    }

    static func dividerJunctions(_ dividers: [GridDivider]) -> [DividerJunction] {
        let tolerance = 1.01
        var seen = Set<String>()
        let unique = dividers.filter { seen.insert($0.id).inserted }
        var out: [DividerJunction] = []
        for column in unique where column.orientation == .vertical {
            for row in unique where row.orientation == .horizontal {
                let x = column.position, y = row.position
                guard y >= column.rect.y - tolerance, y <= column.rect.y + column.rect.h + tolerance,
                      x >= row.rect.x - tolerance, x <= row.rect.x + row.rect.w + tolerance
                else { continue }
                if let i = out.firstIndex(where: { abs($0.x - x) <= tolerance && abs($0.y - y) <= tolerance }) {
                    for divider in [column, row] where !out[i].dividers.contains(where: { $0.id == divider.id }) {
                        out[i].dividers.append(divider)
                    }
                } else {
                    out.append(DividerJunction(x: x, y: y, dividers: [column, row]))
                }
            }
        }
        return out
    }

    /// The junction handle around a meeting point: the gutter crossing plus
    /// `dividerReach` into the panes around it.
    static func junctionRect(
        _ junction: DividerJunction, gridSize: CGSize, gap: Double, scale: CGFloat
    ) -> CGRect {
        let half = CGFloat(max(0, gap)) / 2 + dividerReach
        let center = CGPoint(
            x: CGFloat(junction.x / layoutUnit) * gridSize.width,
            y: CGFloat(junction.y / layoutUnit) * gridSize.height
        )
        return snap(CGRect(x: center.x - half, y: center.y - half, width: 2 * half, height: 2 * half), scale: scale)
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
}

// MARK: - Header

/// Where everything in a pane header goes, in header coordinates (top-left).
/// A left strip (6 pt inset, 4 pt gaps) of tabs and the `+`, then a right
/// cluster (8 pt inset, 4 pt gaps) of the hidden-completion dot,
/// the link and review buttons (when the pane is reviewable) and the
/// minimize, maximize and close buttons, all vertically centered.
///
/// Tabs are chips that share the strip (`grow basis-[180px]`, 120…300 pt);
/// a pane's only tab is a plain title that hugs its text (`min-w-0 shrink`,
/// at most 300 pt) with the `+` right after it.
struct HeaderLayout: Equatable {
    /// The scrolling tab strip; tabs and `+` are in strip-content coordinates.
    var strip: CGRect
    var tabs: [CGRect]
    var plus: CGRect
    /// Width of the strip's content; wider than `strip` when tabs overflow.
    var contentWidth: CGFloat
    var dot: CGRect?
    var doppel: CGRect?
    var usage: CGRect?
    /// The link button (copy session reference), right before review; nil
    /// when not shown.
    var link: CGRect?
    /// The review button, right before minimize; nil when not shown.
    var review: CGRect?
    var minimize: CGRect
    var maximize: CGRect
    var close: CGRect

    static let tabHeight: CGFloat = 22
    static let tabMinWidth: CGFloat = 120
    static let tabMaxWidth: CGFloat = 300
    static let plusSize: CGFloat = 22
    static let buttonSize: CGFloat = 16
    static let dotSize: CGFloat = 6
    static let stripPadding: CGFloat = 6 // pl-1.5
    static let stripGap: CGFloat = 4 // gap-1
    static let clusterPadding: CGFloat = 8 // px-2
    static let clusterGap: CGFloat = 4 // gap-1
    static let dotMargin: CGFloat = 2 // mr-0.5

    /// - Parameters:
    ///   - size: the header strip.
    ///   - tabCount: tab slots in the strip.
    ///   - showsDot: a non-active tab has an unacknowledged completion.
    ///   - showsReview: the pane is reviewable (contract 5).
    ///   - showsLink: the link button shows (left of review, when both do).
    ///   - soloWidth: the width the only tab's content asks for, when the
    ///     strip shows a pane's only tab as a plain title; nil for chips.
    static func compute(
        size: CGSize,
        tabCount: Int,
        showsDot: Bool,
        showsReview: Bool = false,
        showsLink: Bool = false,
        soloWidth: CGFloat? = nil,
        showsDoppel: Bool = false,
        usageWidth: CGFloat = 0
    ) -> HeaderLayout {
        let contentHeight = max(0, size.height)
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
                x: clusterStart - clusterGap - buttonSize, y: centered(buttonSize),
                width: buttonSize, height: buttonSize)
            review = button
            clusterStart = button.minX
        }
        var link: CGRect?
        if showsLink {
            let button = CGRect(
                x: clusterStart - clusterGap - buttonSize, y: centered(buttonSize),
                width: buttonSize, height: buttonSize)
            link = button
            clusterStart = button.minX
        }
        var dot: CGRect?
        if showsDot {
            let dotX = clusterStart - clusterGap - dotMargin - dotSize
            dot = CGRect(x: dotX, y: centered(dotSize), width: dotSize, height: dotSize)
            clusterStart = dotX
        }
        // Preserve room for the first tab and the new-tab button in a narrow split.
        let minStripWidth = stripPadding + plusSize + stripGap + tabMinWidth / 2
        var doppel: CGRect?
        if showsDoppel, clusterStart - minStripWidth >= buttonSize + clusterGap {
            clusterStart -= buttonSize + clusterGap
            doppel = CGRect(x: clusterStart, y: centered(tabHeight), width: buttonSize, height: tabHeight)
        }
        let maxUsage = clusterStart - minStripWidth - clusterPadding - clusterGap
        var usage: CGRect?
        if usageWidth > 0, usageWidth <= maxUsage {
            clusterStart -= usageWidth + clusterGap
            usage = CGRect(x: clusterStart, y: centered(buttonSize), width: usageWidth, height: buttonSize)
        }
        clusterStart -= clusterPadding

        // Left strip: flex-1.
        let stripWidth = max(0, clusterStart)
        let count = max(0, tabCount)
        let free = stripWidth - stripPadding - plusSize - stripGap * CGFloat(count)
        let tabWidth: CGFloat = if count == 0 {
            0
        } else if count == 1, let soloWidth {
            // Hugs its text, shrinking (to nothing at worst) before the `+`
            // is pushed out.
            max(0, min(soloWidth, tabMaxWidth, free))
        } else {
            // Chips grow from a 180 pt basis between 120 and 300.
            min(max(free / CGFloat(count), tabMinWidth), tabMaxWidth)
        }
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
            doppel: doppel,
            usage: usage,
            link: link,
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
        copy.doppel = doppel.map(snap)
        copy.usage = usage.map(snap)
        copy.link = link.map(snap)
        copy.review = review.map(snap)
        copy.minimize = snap(minimize)
        copy.maximize = snap(maximize)
        copy.close = snap(close)
        return copy
    }
}

/// Inside one tab (8 pt inset, 6 pt gaps): a 12 pt kind glyph, the label
/// (truncated), the working dots after it while the harness works, and a
/// 14 pt close button pushed right.
struct TabLayout: Equatable {
    var icon: CGRect?
    var label: CGRect
    var dots: CGRect?
    var close: CGRect?

    static let padding: CGFloat = 8
    static let gap: CGFloat = 6
    static let iconSize: CGFloat = 12
    static let closeSize: CGFloat = 14
    /// `.tab-working-dots`: three 4 pt dots 3 pt apart, 2 pt padding on each
    /// side, 10 pt tall.
    static let dotsWidth: CGFloat = 22
    static let dotsHeight: CGFloat = 10

    static func compute(size: CGSize, hasIcon: Bool, showsClose: Bool, working: Bool = false) -> TabLayout {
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
        var dots: CGRect?
        if working {
            let dotsX = max(left, right - dotsWidth)
            dots = CGRect(x: dotsX, y: (size.height - dotsHeight) / 2, width: dotsWidth, height: dotsHeight)
            right = dotsX - gap
        }
        let label = CGRect(x: left, y: 0, width: max(0, right - left), height: size.height)
        return TabLayout(icon: icon, label: label, dots: dots, close: close)
    }

    /// The width a tab asks for when it hugs its content (a pane's only
    /// tab): its padding, glyph, label and dots.
    static func contentWidth(labelWidth: CGFloat, hasIcon: Bool, showsClose: Bool, working: Bool) -> CGFloat {
        var parts: [CGFloat] = []
        if hasIcon { parts.append(iconSize) }
        if labelWidth > 0 { parts.append(labelWidth) }
        if working { parts.append(dotsWidth) }
        if showsClose { parts.append(closeSize) }
        let gaps = CGFloat(max(0, parts.count - 1)) * gap
        return (2 * padding + parts.reduce(0, +) + gaps).rounded(.up)
    }
}
