import CoreGraphics
@testable import RaumTerm
import XCTest

/// The geometry rule of contract 1 and the header layout, without a window.
final class GeometryTests: XCTestCase {
    private let grid = CGSize(width: 2000, height: 1000)

    func testLayoutUnitsMapOntoTheGrid() {
        let rect = LayoutRect(x: 2500, y: 5000, w: 5000, h: 2500)
        XCTAssertEqual(
            GridGeometry.project(rect, onto: grid),
            CGRect(x: 500, y: 500, width: 1000, height: 250)
        )
    }

    func testPaneFrameIsInsetByHalfTheGapOnEverySide() {
        let left = GridGeometry.paneFrame(
            LayoutRect(x: 0, y: 0, w: 5000, h: 10000), gridSize: grid, gap: 6, maximized: false)
        XCTAssertEqual(left, CGRect(x: 3, y: 3, width: 994, height: 994))

        let right = GridGeometry.paneFrame(
            LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), gridSize: grid, gap: 6, maximized: false)
        XCTAssertEqual(right, CGRect(x: 1003, y: 3, width: 994, height: 994))
        // Adjacent panes leave exactly one gap between them.
        XCTAssertEqual(right.minX - left.maxX, 6)
    }

    func testMaximizedPaneFillsTheBoundsExactly() {
        let maximized = GridGeometry.paneFrame(
            LayoutRect(x: 5000, y: 5000, w: 5000, h: 5000), gridSize: grid, gap: 6, maximized: true)
        XCTAssertEqual(maximized, CGRect(origin: .zero, size: grid))
    }

    func testPaneFrameNeverGoesNegative() {
        let tiny = GridGeometry.paneFrame(
            LayoutRect(x: 0, y: 0, w: 1, h: 1), gridSize: grid, gap: 6, maximized: false)
        XCTAssertEqual(tiny.width, 0)
        XCTAssertEqual(tiny.height, 0)
    }

    func testBodyIsTheFrameInsetByOnePixelAndTheHeader() {
        let size = CGSize(width: 994, height: 994)
        XCTAssertEqual(
            GridGeometry.bodyRect(frameSize: size, headerHeight: 33),
            CGRect(x: 1, y: 33, width: 992, height: 960)
        )
        // The header fills the space between the top border and the body.
        let header = GridGeometry.headerRect(frameSize: size, headerHeight: 33)
        XCTAssertEqual(header, CGRect(x: 1, y: 1, width: 992, height: 32))
        XCTAssertEqual(header.maxY, GridGeometry.bodyRect(frameSize: size, headerHeight: 33).minY)
        XCTAssertEqual(GridGeometry.clipRect(frameSize: size), CGRect(x: 1, y: 1, width: 992, height: 992))
    }

    func testBodyOfAPaneShorterThanItsHeaderIsEmpty() {
        let body = GridGeometry.bodyRect(frameSize: CGSize(width: 100, height: 20), headerHeight: 33)
        XCTAssertEqual(body.height, 0)
        XCTAssertEqual(body.minY, 20)
    }

    func testFlipConvertsTopLeftToBottomLeft() {
        let topLeft = CGRect(x: 10, y: 20, width: 30, height: 40)
        let bottomLeft = GridGeometry.flip(topLeft, height: 100)
        XCTAssertEqual(bottomLeft, CGRect(x: 10, y: 40, width: 30, height: 40))
        XCTAssertEqual(GridGeometry.flip(bottomLeft, height: 100), topLeft)
    }

    func testSnapRoundsEdgesToDevicePixels() {
        let rect = CGRect(x: 10.2, y: 10.3, width: 99.6, height: 50.1)
        XCTAssertEqual(GridGeometry.snap(rect, scale: 2), CGRect(x: 10, y: 10.5, width: 100, height: 50))
        XCTAssertEqual(GridGeometry.snap(rect, scale: 1), CGRect(x: 10, y: 10, width: 100, height: 50))
    }

    func testDividerDragReportsAnAbsoluteLayoutPosition() {
        let start = LayoutRect(x: 4970, y: 0, w: 60, h: 10000)
        // 200 pt right on a 2000 pt grid: +1000 units from the center (5000).
        XCTAssertEqual(
            GridGeometry.dividerPosition(
                startRect: start, orientation: .vertical, pointerDelta: 200, gridExtent: 2000),
            6000, accuracy: 1e-9
        )
        let horizontal = LayoutRect(x: 0, y: 2970, w: 10000, h: 60)
        XCTAssertEqual(
            GridGeometry.dividerPosition(
                startRect: horizontal, orientation: .horizontal, pointerDelta: -100, gridExtent: 1000),
            2000, accuracy: 1e-9
        )
        // Clamped to the grid.
        XCTAssertEqual(
            GridGeometry.dividerPosition(
                startRect: start, orientation: .vertical, pointerDelta: 99999, gridExtent: 2000),
            10000
        )
    }

    func testInterpolation() {
        let from = CGRect(x: 0, y: 0, width: 100, height: 100)
        let to = CGRect(x: 100, y: 50, width: 300, height: 200)
        XCTAssertEqual(GridGeometry.interpolate(from, to, 0), from)
        XCTAssertEqual(GridGeometry.interpolate(from, to, 1), to)
        XCTAssertEqual(GridGeometry.interpolate(from, to, 0.5), CGRect(x: 50, y: 25, width: 200, height: 150))
    }

    // MARK: Header

    func testHeaderRightClusterIsAnchoredRight() {
        let layout = HeaderLayout.compute(size: CGSize(width: 1000, height: 32), tabCount: 1, showsDot: false)
        // px-1.5 → 6 px from the edge; gap-1 → 4 px between 16 px buttons.
        XCTAssertEqual(layout.close, CGRect(x: 978, y: 7.5, width: 16, height: 16))
        XCTAssertEqual(layout.maximize.maxX + 4, layout.close.minX)
        XCTAssertEqual(layout.minimize.maxX + 4, layout.maximize.minX)
        XCTAssertNil(layout.dot)
        // The strip ends where the cluster's left padding starts.
        XCTAssertEqual(layout.strip.maxX, layout.minimize.minX - 6)
        // 22 px tabs are centered over the 31 px above the hairline.
        XCTAssertEqual(layout.tabs[0].minY, 4.5)
    }

    func testTabsGrowFromTheirBasisUpToTheMaximum() {
        let wide = HeaderLayout.compute(size: CGSize(width: 2000, height: 32), tabCount: 2, showsDot: false)
        XCTAssertEqual(wide.tabs.map(\.width), [300, 300])
        XCTAssertEqual(wide.tabs[0].minX, 6)
        XCTAssertEqual(wide.tabs[1].minX, 6 + 300 + 6)
        // `+` sits right after the last tab.
        XCTAssertEqual(wide.plus.minX, wide.tabs[1].maxX + 6)
        XCTAssertEqual(wide.plus.size, CGSize(width: 22, height: 22))
    }

    func testTabsShareTheStripBetweenMinimumAndMaximum() {
        let layout = HeaderLayout.compute(size: CGSize(width: 600, height: 32), tabCount: 2, showsDot: false)
        // strip = 600 − 6 − 3·16 − 2·4 − 6 = 532; free = 532 − 6 − 22 − 2·6 = 492.
        XCTAssertEqual(layout.strip.width, 532)
        XCTAssertEqual(layout.tabs[0].width, 246)
        XCTAssertEqual(layout.plus.maxX, layout.strip.width)
    }

    func testTabsOverflowAtTheirMinimumWidth() {
        let layout = HeaderLayout.compute(size: CGSize(width: 400, height: 32), tabCount: 4, showsDot: false)
        XCTAssertEqual(layout.tabs.map(\.width), [120, 120, 120, 120])
        XCTAssertGreaterThan(layout.contentWidth, layout.strip.width)
    }

    func testCompletionDotNarrowsTheStrip() {
        let without = HeaderLayout.compute(size: CGSize(width: 800, height: 32), tabCount: 2, showsDot: false)
        let with = HeaderLayout.compute(size: CGSize(width: 800, height: 32), tabCount: 2, showsDot: true)
        let dot = try? XCTUnwrap(with.dot)
        XCTAssertEqual(dot?.size, CGSize(width: 6, height: 6))
        // mr-0.5 + gap-1 between the dot and minimize.
        XCTAssertEqual((dot?.maxX ?? 0) + 6, with.minimize.minX)
        XCTAssertEqual(without.strip.width - with.strip.width, 12)
    }

    func testReviewButtonSitsRightBeforeMinimizeAndNarrowsTheStrip() throws {
        let without = HeaderLayout.compute(size: CGSize(width: 800, height: 32), tabCount: 2, showsDot: false)
        XCTAssertNil(without.review)
        let with = HeaderLayout.compute(
            size: CGSize(width: 800, height: 32), tabCount: 2, showsDot: false, showsReview: true)
        let review = try XCTUnwrap(with.review)
        XCTAssertEqual(review.size, CGSize(width: 16, height: 16))
        XCTAssertEqual(review.minY, with.minimize.minY)
        XCTAssertEqual(review.maxX + 4, with.minimize.minX, "gap-1 before minimize")
        XCTAssertEqual(with.minimize, without.minimize, "the other buttons stay put")
        XCTAssertEqual(without.strip.width - with.strip.width, 20, "one more button and its gap")
        XCTAssertEqual(with.strip.maxX, review.minX - 6, "tabs end before the cluster")
        // The completion dot moves left of it.
        let dotted = HeaderLayout.compute(
            size: CGSize(width: 800, height: 32), tabCount: 2, showsDot: true, showsReview: true)
        let dot = try XCTUnwrap(dotted.dot)
        XCTAssertEqual(dot.maxX + 6, try XCTUnwrap(dotted.review).minX)
        XCTAssertEqual(dotted.snapped(scale: 2).review, dotted.review)
    }

    func testTabInteriorLayout() {
        let layout = TabLayout.compute(size: CGSize(width: 180, height: 22), hasIcon: true, showsClose: true)
        XCTAssertEqual(layout.icon, CGRect(x: 10, y: 5, width: 12, height: 12))
        XCTAssertEqual(layout.close, CGRect(x: 156, y: 4, width: 14, height: 14))
        XCTAssertEqual(layout.label, CGRect(x: 28, y: 0, width: 122, height: 22))

        let bare = TabLayout.compute(size: CGSize(width: 180, height: 22), hasIcon: false, showsClose: false)
        XCTAssertNil(bare.icon)
        XCTAssertNil(bare.close)
        XCTAssertEqual(bare.label, CGRect(x: 10, y: 0, width: 160, height: 22))
    }

    func testDividerGripRestsShortAndCenteredAndBloomsWhenLit() {
        let size = CGSize(width: 6, height: 1000)
        let rest = DividerGrip.rect(in: size, orientation: .vertical, expanded: false)
        XCTAssertEqual(rest, CGRect(x: 2.25, y: 486, width: 1.5, height: 28))
        let lit = DividerGrip.rect(in: size, orientation: .vertical, expanded: true)
        XCTAssertEqual(lit.minY, 60, accuracy: 1e-9)
        XCTAssertEqual(lit.height, 880, accuracy: 1e-9)
        let horizontal = DividerGrip.rect(in: CGSize(width: 1000, height: 6), orientation: .horizontal, expanded: false)
        XCTAssertEqual(horizontal, CGRect(x: 486, y: 2.25, width: 28, height: 1.5))
    }
}
