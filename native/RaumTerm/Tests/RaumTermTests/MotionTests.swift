import AppKit
@testable import RaumTerm
import XCTest

/// Pane motion: `dev`'s layout-motion tokens, tracks that retarget without
/// restarting (continuous in position and velocity), a scale that stays
/// centered while the pane resizes, entrances, and the drag's snap arriving
/// at its landing size and scale in one motion.
@MainActor
final class MotionTests: XCTestCase {
    private let ease = MotionTiming(duration: 0.24, curve: CubicBezier(PaneMotion.defaultEase))

    func testTheMotionIsDevsLayoutMotion() {
        // `--pane-ease: cubic-bezier(0.32, 0.72, 0, 1)`, `--pane-move: 240ms`,
        // `--pane-zoom: 320ms`, `pane-enter 280ms`, the drag reflow 200 ms.
        let motion = PaneMotion.standard
        XCTAssertEqual(motion.ease, CubicBezier(0.32, 0.72, 0, 1))
        XCTAssertEqual(motion.move, 0.24)
        XCTAssertEqual(motion.zoom, 0.32)
        XCTAssertEqual(PaneMotion.enterDuration, 0.28)
        XCTAssertEqual(motion.enterScale, 0.96)
        XCTAssertEqual(motion.enterOpacity, 0)
        XCTAssertEqual(PaneMotion.dragReflowDuration, 0.20)
        XCTAssertEqual(motion.recedeScale, 0.97)
        XCTAssertEqual(motion.dragTiming.duration, 0.20)
    }

    func testATrackSettlesOnItsTarget() {
        var track = MotionTrack(CGRect(x: 0, y: 0, width: 100, height: 100))
        let target = CGRect(x: 200, y: 50, width: 300, height: 100)
        track.retarget(to: target, at: 10, timing: ease)
        XCTAssertEqual(track.target, target, "the model is the destination at once")
        XCTAssertEqual(track.frame(at: 10), CGRect(x: 0, y: 0, width: 100, height: 100), "drawn where it was")
        XCTAssertEqual(track.frame(at: 10.24), target)
        XCTAssertTrue(track.isMoving(at: 10.1))
        XCTAssertFalse(track.isMoving(at: 10.25))
        // The curve leaves fast and settles slowly.
        XCTAssertGreaterThan(track.frame(at: 10.06).minX, 100)
    }

    func testARetargetBendsTheMotionInsteadOfRestartingIt() {
        var track = MotionTrack(CGRect(x: 0, y: 0, width: 100, height: 100))
        track.retarget(to: CGRect(x: 400, y: 0, width: 100, height: 100), at: 0, timing: ease)
        let t = 0.08
        let before = track.frame(at: t)
        let velocityBefore = (track.frame(at: t).minX - track.frame(at: t - 0.001).minX) / 0.001
        // The destination changes mid-flight.
        track.retarget(to: CGRect(x: 0, y: 300, width: 100, height: 100), at: t, timing: ease)
        // Continuous in position…
        XCTAssertEqual(track.frame(at: t).minX, before.minX, accuracy: 1e-6)
        XCTAssertEqual(track.frame(at: t).minY, before.minY, accuracy: 1e-6)
        // …and in velocity: the old motion keeps decaying while the new one
        // starts, so the pane does not jerk.
        let velocityAfter = (track.frame(at: t + 0.001).minX - track.frame(at: t).minX) / 0.001
        XCTAssertEqual(velocityAfter, velocityBefore, accuracy: abs(velocityBefore) * 0.05 + 1)
        XCTAssertEqual(track.residuals.count, 2)
        XCTAssertEqual(track.frame(at: 1), CGRect(x: 0, y: 300, width: 100, height: 100))
    }

    func testFollowingThePointerKeepsASettlingMotionGoing() {
        var track = MotionTrack(CGRect(x: 0, y: 0, width: 100, height: 100))
        track.retarget(to: CGRect(x: 100, y: 0, width: 100, height: 100), at: 0, timing: ease)
        let residuals = track.residuals
        track.shift(to: CGRect(x: 150, y: 20, width: 100, height: 100))
        XCTAssertEqual(track.residuals, residuals, "the glide keeps settling")
        XCTAssertEqual(track.frame(at: 1), CGRect(x: 150, y: 20, width: 100, height: 100))
        track.retarget(to: .zero, at: 0.1, timing: nil)
        XCTAssertTrue(track.residuals.isEmpty, "a jump stops every motion")
        XCTAssertEqual(track.frame(at: 0.1), .zero)
    }

    func testAScaleTrackRetargetsAndEnters() {
        var scale = ScaleTrack()
        XCTAssertTrue(scale.isIdentity(at: 0))
        scale.retarget(to: 0.965, at: 0, timing: ease)
        XCTAssertEqual(scale.value(at: 0), 1)
        XCTAssertEqual(scale.value(at: 1), 0.965)
        XCTAssertFalse(scale.isIdentity(at: 1), "held at the drag-time shrink")
        scale.retarget(to: 1, at: 1, timing: ease)
        XCTAssertTrue(scale.isIdentity(at: 2))
        scale.start(from: 0.96, at: 2, timing: ease)
        XCTAssertEqual(scale.value(at: 2), 0.96, accuracy: 1e-9)
        XCTAssertEqual(scale.value(at: 3), 1)
    }

    func testTheScaleStaysCenteredWhileThePaneResizes() {
        var motion = MotionTrack(CGRect(x: 0, y: 0, width: 394, height: 594))
        motion.retarget(to: CGRect(x: 0, y: 0, width: 794, height: 294), at: 0, timing: ease)
        var scale = ScaleTrack()
        scale.retarget(to: 0.965, at: 0, timing: ease)
        let samples = TransformSamples.samples(scale: scale, motion: motion, now: 0)
        XCTAssertGreaterThan(samples.count, 10)
        XCTAssertEqual(samples.first?.time, 0)
        XCTAssertEqual(samples.last?.time ?? 0, 0.24, accuracy: 1e-9)
        for sample in samples {
            let size = motion.frame(at: sample.time).size
            let scaled = sample.value.apply(to: size)
            XCTAssertEqual(scaled.midX, size.width / 2, accuracy: 1e-6)
            XCTAssertEqual(scaled.midY, size.height / 2, accuracy: 1e-6)
        }
        XCTAssertEqual(CenteredScale(scale: 0.965, size: CGSize(width: 794, height: 294)).tx, 0.035 * 397, accuracy: 1e-9)
    }

    func testHowAPaneComesOntoTheGrid() {
        func classify(canAnimate: Bool = true, animated: Bool = true, entering: Bool = false, restoring: Bool = false) -> PaneEntrance {
            PaneEntrance.classify(canAnimate: canAnimate, animated: animated, entering: entering, restoring: restoring)
        }
        XCTAssertEqual(classify(canAnimate: false, entering: true), .instant, "no window, no motion")
        XCTAssertEqual(classify(entering: true), .enter, "the web's `entering`: a split, a spawn, a restore from the dock")
        XCTAssertEqual(classify(animated: false, entering: true), .enter, "whatever `animate` is")
        XCTAssertEqual(classify(), .instant, "anything else appears at once, as on the web")
        XCTAssertEqual(classify(restoring: true), .recede, "uncovered by a restore: rises back")
        XCTAssertEqual(classify(animated: false, restoring: true), .instant)
    }

    func testTheMotionObjectDecidesAndWhatItLeavesOutDoesNotRun() throws {
        let snapshot = try XCTUnwrap(GridSnapshot.decode("""
        { "theme": { "motion": {
            "move": { "durationMs": 240, "easing": [0.32, 0.72, 0, 1] },
            "zoom": { "durationMs": 320, "easing": [0.32, 0.72, 0, 1] },
            "dragReflow": { "durationMs": 200, "easing": [0.32, 0.72, 0, 1] },
            "enter": { "durationMs": 280, "easing": [0.32, 0.72, 0, 1], "opacity": 0, "scale": 0.96 },
            "maximizeSiblings": { "scale": 0.97, "out": { "durationMs": 140, "easing": [0, 0, 0.58, 1] },
                                  "in": { "durationMs": 220, "easing": [0, 0, 0.58, 1], "delayMs": 100 } } } } }
        """))
        let motion = GridPalette(snapshot.theme).motion
        XCTAssertEqual(motion.move, 0.24)
        XCTAssertEqual(motion.zoom, 0.32)
        XCTAssertEqual(motion.drag.duration, 0.2)
        XCTAssertEqual(motion.enter.duration, 0.28)
        XCTAssertEqual(motion.siblingsOut.duration, 0.14)
        XCTAssertEqual(motion.siblingsIn.duration, 0.22)
        XCTAssertEqual(motion.siblingsInDelay, 0.1, accuracy: 1e-9)
        XCTAssertEqual(motion.shrink.duration, 0, "`dragShrink` left out: it does not run")
        XCTAssertEqual([motion.enterScale, motion.enterOpacity, motion.recedeScale], [0.96, 0, 0.97])
        // A theme that changes the tokens changes the native motion with them.
        let themed = try XCTUnwrap(GridSnapshot.decode("""
        { "theme": { "motion": {
            "enter": { "durationMs": 280, "easing": [0.32, 0.72, 0, 1], "opacity": 0.5, "scale": 0.9 },
            "maximizeSiblings": { "scale": 0.95, "out": { "durationMs": 140, "easing": [0, 0, 0.58, 1] },
                                  "in": { "durationMs": 220, "easing": [0, 0, 0.58, 1] } } } } }
        """))
        let custom = GridPalette(themed.theme).motion
        XCTAssertEqual([custom.enterScale, custom.enterOpacity, custom.recedeScale], [0.9, 0.5, 0.95])
        // Reduced motion: an empty object stills everything, and the
        // maximized pane's siblings just hide (no sink).
        let reduced = try XCTUnwrap(GridSnapshot.decode(#"{ "theme": { "motion": {} } }"#))
        let still = GridPalette(reduced.theme).motion
        XCTAssertEqual([still.move, still.zoom, still.drag.duration, still.enter.duration], [0, 0, 0, 0])
        XCTAssertEqual(still.recedeScale, 1)
        // Without it: `styles.css`'s values.
        XCTAssertEqual(GridPalette(GridThemeSpec()).motion, PaneMotion.standard)
        XCTAssertEqual(PaneMotion.standard.shrink.duration, 0.24)
    }

    // MARK: Views

    func testAMoveAnimatesEveryLaidOutLayerAndARetargetAddsToIt() throws {
        var spec = GridThemeSpec()
        spec.numbers = ["headerHeight": 33]
        let palette = GridPalette(spec)
        let pane = GridPaneView(model: GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 0, h: 0), kind: "codex",
                                                activeTabId: "t", tabs: [GridTab(id: "t", label: "a")]))
        let host = GridBaseView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        host.addSubview(pane)
        let font = GridFonts.font(family: palette.chromeFontFamily, size: palette.chromeFontSize)
        pane.configure(model: pane.model, chrome: PaneChrome(focused: false, anyFocused: false, maximized: false),
                       palette: palette, font: font)
        pane.move(to: CGRect(x: 0, y: 0, width: 400, height: 300), timing: nil)
        XCTAssertFalse(MotionLayers.isMoving(pane), "the first placement lands directly")

        pane.move(to: CGRect(x: 100, y: 50, width: 600, height: 400), timing: ease)
        XCTAssertEqual(pane.frame, CGRect(x: 100, y: 50, width: 600, height: 400), "the model is final at once")
        XCTAssertTrue(MotionLayers.isMoving(pane))
        let headerKeys = pane.headerView.layer?.animationKeys()?.filter { $0.hasPrefix(MotionLayers.keyPrefix) } ?? []
        XCTAssertFalse(headerKeys.isEmpty, "the header moves with the frame")
        let paneKeys = pane.layer?.animationKeys()?.filter { $0.hasPrefix(MotionLayers.keyPrefix) } ?? []
        // A new destination mid-flight: the motion in flight keeps running.
        pane.move(to: CGRect(x: 0, y: 0, width: 300, height: 300), timing: ease)
        let after = pane.layer?.animationKeys()?.filter { $0.hasPrefix(MotionLayers.keyPrefix) } ?? []
        XCTAssertTrue(Set(paneKeys).isSubset(of: Set(after)), "retargeted, not restarted")
        XCTAssertGreaterThan(after.count, paneKeys.count)
        XCTAssertTrue(try XCTUnwrap(pane.layer?.animation(forKey: after.last!) as? CABasicAnimation).isAdditive)
        // A jump stops everything.
        pane.move(to: CGRect(x: 10, y: 10, width: 300, height: 300), timing: nil)
        XCTAssertFalse(MotionLayers.isMoving(pane))
        XCTAssertFalse(pane.isMoving())
    }

    func testTheSnapArrivesAtItsLandingSizeAndScaleInOneMotion() throws {
        let host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        let grid = GridView(emit: { _ in })
        host.addSubview(grid)
        defer { grid.tearDown() }
        func snapshot(a: LayoutRect, b: LayoutRect, drag: GridDragPreview? = nil) -> GridSnapshot {
            GridSnapshot(
                bounds: CSSRect(x: 0, y: 100, width: 800, height: 600), gap: 6,
                animate: GridAnimation(durationMs: 200, easing: PaneMotion.defaultEase),
                panes: [
                    GridPane(id: "a", rect: a, kind: "codex", activeTabId: "t", tabs: [GridTab(id: "t")], draggable: true),
                    GridPane(id: "b", rect: b, kind: "codex", activeTabId: "u", tabs: [GridTab(id: "u")], draggable: true),
                ],
                dropTargets: true, drag: drag)
        }
        let left = LayoutRect(x: 0, y: 0, w: 5000, h: 10000)
        let right = LayoutRect(x: 5000, y: 0, w: 5000, h: 10000)
        let t0 = CACurrentMediaTime()
        grid.apply(snapshot(a: left, b: right))
        let a = try XCTUnwrap(grid.paneView("a"))
        grid.pressBegan(pane: "a", tab: nil, at: CGPoint(x: 200, y: 19))
        grid.pressMoved(to: CGPoint(x: 400, y: 590), time: t0)
        XCTAssertEqual(a.scale.target, GridPaneView.liftScale)
        grid.dwellElapsed(at: t0 + 0.2)
        grid.apply(snapshot(a: LayoutRect(x: 0, y: 5000, w: 10000, h: 5000), b: LayoutRect(x: 0, y: 0, w: 10000, h: 5000),
                            drag: GridDragPreview(source: "a")))
        XCTAssertTrue(a.snapped)
        let frameMotion = try XCTUnwrap(a.motion.residuals.last)
        let scaleMotion = try XCTUnwrap(a.scale.residuals.last)
        // Frame and scale on one clock and one curve: the card arrives at its
        // landing size and its landing scale together.
        XCTAssertEqual(scaleMotion.timing, frameMotion.timing)
        XCTAssertEqual(scaleMotion.start, frameMotion.start, accuracy: 0.05)
        XCTAssertEqual(a.scale.target, GridPaneView.dndShrink)
        // No pop: the scale goes from the lift straight to the shrink, never
        // below it.
        let start = scaleMotion.start
        for step in 0 ... 40 {
            let value = a.scale.value(at: start + Double(step) * 0.01)
            XCTAssertGreaterThanOrEqual(value, GridPaneView.dndShrink - 1e-9)
            XCTAssertLessThanOrEqual(value, GridPaneView.liftScale + 1e-9)
        }
        grid.cancelDrag()
    }
}
