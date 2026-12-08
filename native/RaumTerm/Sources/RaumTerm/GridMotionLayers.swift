import AppKit

// Core Animation side of `MotionTrack` (`GridMotion.swift`).
//
// A pane moves the way iOS retargets layout animations: its views take their
// new frames at once (the model), and every layer whose geometry changed
// gets an *additive* animation from its old geometry minus the new one back
// to zero. Animations already running are left alone, so a new destination
// adds a motion instead of restarting one: the sum stays continuous, in
// position and in velocity, however often the destination changes.
//
// Everything a pane lays out moves this way, together (frame, header, tabs,
// buttons, body, rings), on the same clock and curve. Each property has one
// owner: frames here, the pane's transform in `GridPaneView`
// (`raum.transform`), opacities in `fade` (`raum.fade`).

@MainActor
enum MotionLayers {
    /// A layer's model geometry.
    struct Geometry {
        var layer: CALayer
        var position: CGPoint
        var size: CGSize
    }

    private static var counter = 0
    /// Prefix of every additive frame animation.
    static let keyPrefix = "raum.move."

    /// `root` and the grid views below it: the views a pane lays out. The
    /// terminals (and anything else that is not a grid view) keep their own
    /// geometry.
    static func views(in root: NSView) -> [NSView] {
        var result: [NSView] = [root]
        var index = 0
        while index < result.count {
            for child in result[index].subviews where child is GridBaseView {
                result.append(child)
            }
            index += 1
        }
        return result
    }

    static func capture(_ root: NSView) -> [ObjectIdentifier: Geometry] {
        var geometry: [ObjectIdentifier: Geometry] = [:]
        for view in views(in: root) {
            guard let layer = view.layer else { continue }
            geometry[ObjectIdentifier(view)] = Geometry(
                layer: layer, position: layer.position, size: layer.bounds.size)
        }
        return geometry
    }

    /// Animate every layer under `root` whose geometry changed since
    /// `before` from where it was back to where it is now, additively.
    /// Views that were not there before land directly.
    static func animate(
        root: NSView,
        from before: [ObjectIdentifier: Geometry],
        timing: MotionTiming,
        start: CFTimeInterval
    ) {
        guard timing.duration > 0 else { return }
        let function = timingFunction(timing.curve)
        for view in views(in: root) {
            guard let layer = view.layer, let old = before[ObjectIdentifier(view)], old.layer === layer
            else { continue }
            let dx = old.position.x - layer.position.x
            let dy = old.position.y - layer.position.y
            let dw = old.size.width - layer.bounds.width
            let dh = old.size.height - layer.bounds.height
            if dx != 0 || dy != 0 {
                add(layer, "position", from: NSValue(point: CGPoint(x: dx, y: dy)), to: NSValue(point: .zero),
                    timing: timing, function: function, start: start)
            }
            if dw != 0 || dh != 0 {
                // The size alone: a rectangle with a negative width (a layer
                // that grows) is normalised by the render server into one
                // with a shifted origin, which draws the layer's contents
                // displaced by the whole difference and sliding back.
                add(layer, "bounds.size", from: NSValue(size: CGSize(width: dw, height: dh)),
                    to: NSValue(size: .zero), timing: timing, function: function, start: start)
            }
        }
    }

    private static func add(
        _ layer: CALayer,
        _ keyPath: String,
        from: NSValue,
        to: NSValue,
        timing: MotionTiming,
        function: CAMediaTimingFunction,
        start: CFTimeInterval
    ) {
        counter += 1
        let animation = CABasicAnimation(keyPath: keyPath)
        animation.isAdditive = true
        animation.fromValue = from
        animation.toValue = to
        animation.duration = timing.duration
        animation.timingFunction = function
        animation.beginTime = start
        animation.fillMode = .backwards
        layer.add(animation, forKey: "\(keyPrefix)\(counter)")
    }

    /// Stop every frame motion under `root`: everything is drawn where its
    /// model is.
    static func stop(_ root: NSView) {
        for view in views(in: root) {
            guard let layer = view.layer else { continue }
            for key in layer.animationKeys() ?? [] where key.hasPrefix(keyPrefix) {
                layer.removeAnimation(forKey: key)
            }
        }
    }

    /// Whether any layer under `root` is still moving (inspection for tests).
    static func isMoving(_ root: NSView) -> Bool {
        views(in: root).contains { view in
            (view.layer?.animationKeys() ?? []).contains { $0.hasPrefix(keyPrefix) }
        }
    }

    static func timingFunction(_ curve: CubicBezier) -> CAMediaTimingFunction {
        CAMediaTimingFunction(
            controlPoints: Float(curve.x1), Float(curve.y1), Float(curve.x2), Float(curve.y2))
    }
}

/// The one owner of a view's opacity: fade from what is on screen to
/// `alpha`, after `delay`. The model takes the final value at once (hit
/// testing and tests read it); `completion` runs when the fade is over,
/// unless a newer fade of the same view replaced it.
@MainActor
func fade(
    _ view: NSView,
    to alpha: CGFloat,
    from start: CGFloat? = nil,
    duration: Double,
    delay: Double = 0,
    timing: CAMediaTimingFunction = CAMediaTimingFunction(name: .easeOut),
    completion: (() -> Void)? = nil
) {
    guard let layer = view.layer else {
        view.alphaValue = alpha
        completion?()
        return
    }
    let shown = start ?? CGFloat(layer.presentation()?.opacity ?? layer.opacity)
    let token = FadeToken.next()
    // A pending completion of an earlier fade no longer applies.
    FadeToken.current[ObjectIdentifier(view)] = completion == nil ? nil : token
    layer.removeAnimation(forKey: "opacity")
    view.alphaValue = alpha
    guard duration > 0, shown != alpha || layer.animation(forKey: "raum.fade") != nil else {
        layer.removeAnimation(forKey: "raum.fade")
        FadeToken.current[ObjectIdentifier(view)] = nil
        completion?()
        return
    }
    let animation = CABasicAnimation(keyPath: "opacity")
    animation.fromValue = Float(shown)
    animation.toValue = Float(alpha)
    animation.duration = duration
    animation.beginTime = CACurrentMediaTime() + max(0, delay)
    animation.fillMode = .backwards
    animation.timingFunction = timing
    layer.add(animation, forKey: "raum.fade")
    guard let completion else { return }
    let id = ObjectIdentifier(view)
    DispatchQueue.main.asyncAfter(deadline: .now() + max(0, delay) + duration) {
        MainActor.assumeIsolated {
            guard FadeToken.current[id] == token else { return }
            FadeToken.current[id] = nil
            completion()
        }
    }
}

/// Which fade of a view is the latest.
@MainActor
private enum FadeToken {
    static var counter = 0
    static var current: [ObjectIdentifier: Int] = [:]

    static func next() -> Int {
        counter += 1
        return counter
    }
}

/// `ease` and `ease-out` as CSS defines them.
let cssEase = CAMediaTimingFunction(controlPoints: 0.25, 0.1, 0.25, 1)
let cssEaseOut = CAMediaTimingFunction(controlPoints: 0, 0, 0.58, 1)
