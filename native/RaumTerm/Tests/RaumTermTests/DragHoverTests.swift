import CoreGraphics
@testable import RaumTerm
import XCTest

/// The dwell gate (`DragHover`): a landing engages after the pointer held it
/// for `EDGE_PREVIEW_DWELL_MS` (140 ms), lets go the moment the pointer is on
/// another landing or none, and restarts the dwell for the next one. No
/// timers: time is an input.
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

    func testLeavingAnEngagedLandingLetsGoAtOnce() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.2)
        XCTAssertEqual(hover.hover(nil, at: 0.3), .disengage)
        XCTAssertNil(hover.engaged)
        XCTAssertNil(hover.hovered)
        XCTAssertNil(hover.deadline)
        XCTAssertNil(hover.tick(at: 5), "nothing to engage")
    }

    func testAnotherLandingLetsGoThenEngagesAfterItsOwnDwell() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.2)
        XCTAssertEqual(hover.hover(root, at: 1), .disengage)
        XCTAssertNil(hover.tick(at: 1.1))
        XCTAssertEqual(hover.tick(at: 1.14), .engage(root))
    }

    func testComingBackRestartsTheDwell() {
        var hover = DragHover()
        _ = hover.hover(left, at: 0)
        _ = hover.tick(at: 0.2)
        _ = hover.hover(nil, at: 0.3)
        XCTAssertNil(hover.hover(left, at: 0.31))
        XCTAssertNil(hover.tick(at: 0.4))
        XCTAssertEqual(hover.tick(at: 0.45), .engage(left))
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
        // Into the interior: lets go.
        XCTAssertEqual(
            hover.move(to: CGPoint(x: 700, y: 300), at: 0.4, gridSize: grid, candidates: candidates), .disengage)
        // Nothing takes drops: no landing anywhere.
        XCTAssertNil(hover.move(to: CGPoint(x: 10, y: 300), at: 0.5, gridSize: grid, candidates: nil))
        XCTAssertNil(hover.hovered)
    }
}
