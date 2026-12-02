import CoreGraphics
@testable import RaumTerm
import XCTest

/// The dwell gate (`DragHover`): a landing engages after the pointer held it
/// for `EDGE_PREVIEW_DWELL_MS` (140 ms); an engaged landing stays at least
/// `minimumHold` and lets go only after `leaveGrace` off it, and another
/// landing replaces it directly once it has dwelt. No timers: time is an
/// input.
final class DragHoverTests: XCTestCase {
    private let left = DropTarget(pane: "b", zone: .left)
    private let bottom = DropTarget(pane: "b", zone: .bottom)
    private let root = DropTarget(pane: nil, zone: .right)

    func testTheDwellIs140Milliseconds() {
        XCTAssertEqual(DragHover.dwell, 0.14, accuracy: 1e-9)
    }

    func testALandingEngagesAfterTheDwellEvenWithoutMovement() {
        var hover = DragHover()
        XCTAssertNil(hover.hover(left, at: 10))
        XCTAssertEqual(hover.hovered, left)
        XCTAssertNil(hover.engaged)
        XCTAssertEqual(hover.deadline ?? 0, 10.14, accuracy: 1e-9)
        XCTAssertNil(hover.tick(at: 10.1), "not yet")
        XCTAssertEqual(hover.tick(at: 10.14), .engage(left))
        XCTAssertEqual(hover.engaged, left)
        XCTAssertNil(hover.deadline, "nothing left to wait for")
        XCTAssertNil(hover.tick(at: 11), "engages once")
    }

    func testMovingWithinTheSameLandingKeepsTheDwellAndTheEngagement() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        XCTAssertNil(hover.hover(left, at: 0.05))
        XCTAssertNil(hover.hover(left, at: 0.1))
        // A move past the deadline engages as the timer would.
        XCTAssertEqual(hover.hover(left, at: 0.15), .engage(left))
        XCTAssertNil(hover.hover(left, at: 0.3), "held")
        XCTAssertEqual(hover.engaged, left)
    }

    func testSweepingAcrossLandingsRestartsTheDwell() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        XCTAssertNil(hover.hover(bottom, at: 0.1))
        XCTAssertNil(hover.tick(at: 0.2), "the dwell restarted at 0.1")
        XCTAssertEqual(hover.tick(at: 0.24), .engage(bottom))
    }

    func testTheHoldsAreAPaneMoveAndAShortGrace() {
        XCTAssertEqual(DragHover.minimumHold, 0.24, accuracy: 1e-9, "one `--pane-move`")
        XCTAssertEqual(DragHover.leaveGrace, 0.10, accuracy: 1e-9)
    }

    func testLeavingAnEngagedLandingLetsGoAfterTheGrace() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        XCTAssertEqual(hover.tick(at: 0.2), .engage(left))
        // Off it, well past the minimum hold: lets go after the grace.
        XCTAssertNil(hover.hover(nil, at: 0.5), "a graze is not a leave")
        XCTAssertEqual(hover.engaged, left, "still previewed")
        XCTAssertNil(hover.hovered)
        XCTAssertEqual(hover.deadline ?? 0, 0.6, accuracy: 1e-9)
        XCTAssertNil(hover.tick(at: 0.55))
        XCTAssertEqual(hover.tick(at: 0.6), .disengage)
        XCTAssertNil(hover.engaged)
        XCTAssertNil(hover.deadline)
        XCTAssertNil(hover.tick(at: 5), "nothing to engage")
    }

    func testGrazingAZoneBoundaryDoesNotFlap() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.14)
        // The pointer jitters off and back within the grace: nothing changes.
        for step in 0 ..< 10 {
            let time = 0.5 + Double(step) * 0.03
            XCTAssertNil(hover.hover(step.isMultiple(of: 2) ? nil : left, at: time))
        }
        XCTAssertEqual(hover.engaged, left)
    }

    func testAPreviewStaysAtLeastTheMinimumHold() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        XCTAssertEqual(hover.tick(at: 0.14), .engage(left))
        // Left at once: the preview still finishes its reflow first.
        XCTAssertNil(hover.hover(nil, at: 0.15))
        XCTAssertNil(hover.tick(at: 0.26), "grace over, hold not")
        XCTAssertEqual(hover.deadline ?? 0, 0.38, accuracy: 1e-9)
        XCTAssertEqual(hover.tick(at: 0.38), .disengage)
    }

    func testAnotherLandingReplacesTheEngagedOneDirectly() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.2)
        // No trip back through the real layout: one change, to the new one.
        XCTAssertNil(hover.hover(root, at: 1))
        XCTAssertEqual(hover.engaged, left)
        XCTAssertNil(hover.tick(at: 1.1))
        XCTAssertEqual(hover.tick(at: 1.14), .engage(root))
        XCTAssertEqual(hover.engaged, root)
    }

    func testAReplacementWaitsForTheMinimumHoldToo() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.14)
        XCTAssertNil(hover.hover(bottom, at: 0.15))
        XCTAssertNil(hover.tick(at: 0.29), "dwelt, but left has not been shown long enough")
        XCTAssertEqual(hover.tick(at: 0.38), .engage(bottom))
    }

    func testComingBackWithinTheGraceKeepsTheEngagement() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.2)
        _ = hover.hover(nil, at: 0.5)
        XCTAssertNil(hover.hover(left, at: 0.55))
        XCTAssertEqual(hover.engaged, left)
        XCTAssertNil(hover.deadline, "nothing pending")
        XCTAssertNil(hover.tick(at: 2))
    }

    func testComingBackAfterLettingGoRestartsTheDwell() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.2)
        _ = hover.hover(nil, at: 0.5)
        XCTAssertEqual(hover.tick(at: 0.6), .disengage)
        XCTAssertNil(hover.hover(left, at: 0.61))
        XCTAssertNil(hover.tick(at: 0.7))
        XCTAssertEqual(hover.tick(at: 0.75), .engage(left))
    }

    func testResetLetsGoOnlyWhenEngaged() {
        var hover = DragHover()
        XCTAssertNil(hover.reset())
        _ = hover.hover(left, at: 0)
        XCTAssertNil(hover.reset(at: 0.05), "was only hovering")
        XCTAssertNil(hover.hovered)
        _ = hover.hover(left, at: 1)
        _ = hover.tick(at: 1.2)
        XCTAssertEqual(hover.reset(at: 1.3), .disengage)
    }

    func testMoveClassifiesWithTheWebsHysteresis() {
        let grid = CGSize(width: 1000, height: 600)
        let candidates = [
            DropCandidate(id: "a", rect: CGRect(x: 0, y: 0, width: 500, height: 600)),
            DropCandidate(id: "b", rect: CGRect(x: 500, y: 0, width: 500, height: 600)),
        ]
        var hover = DragHover()
        XCTAssertNil(hover.move(to: CGPoint(x: 520, y: 300), at: 0, gridSize: grid, candidates: candidates))
        XCTAssertEqual(hover.hovered, left)
        XCTAssertEqual(hover.move(to: CGPoint(x: 525, y: 300), at: 0.2, gridSize: grid, candidates: candidates), .engage(left))
        // 60 pt in: past the 32 pt entry band, inside the 64 pt exit band.
        XCTAssertNil(hover.move(to: CGPoint(x: 560, y: 300), at: 0.3, gridSize: grid, candidates: candidates))
        XCTAssertEqual(hover.engaged, left)
        // Into the interior: lets go once the grace is over.
        XCTAssertNil(hover.move(to: CGPoint(x: 700, y: 300), at: 0.5, gridSize: grid, candidates: candidates))
        XCTAssertEqual(hover.tick(at: 0.6), .disengage)
        // Nothing takes drops: no landing anywhere.
        XCTAssertNil(hover.move(to: CGPoint(x: 10, y: 300), at: 0.7, gridSize: grid, candidates: nil))
        XCTAssertNil(hover.hovered)
    }
}
