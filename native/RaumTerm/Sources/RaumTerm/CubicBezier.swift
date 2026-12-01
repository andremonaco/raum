import Foundation

/// A CSS `cubic-bezier(x1, y1, x2, y2)` timing curve, evaluated the way
/// browsers and Core Animation do: solve x(t) = time for t, return y(t).
///
/// The grid needs it to know where an in-flight animation *is* when the next
/// snapshot interrupts it, so the new motion starts from what is on screen.
struct CubicBezier: Equatable {
    var x1: Double
    var y1: Double
    var x2: Double
    var y2: Double

    init(_ x1: Double, _ y1: Double, _ x2: Double, _ y2: Double) {
        // x control points must stay in 0…1 for x(t) to be monotonic.
        self.x1 = min(max(x1, 0), 1)
        self.y1 = y1
        self.x2 = min(max(x2, 0), 1)
        self.y2 = y2
    }

    init(_ points: [Double]) {
        if points.count == 4 {
            self.init(points[0], points[1], points[2], points[3])
        } else {
            let fallback = GridAnimation.defaultEasing
            self.init(fallback[0], fallback[1], fallback[2], fallback[3])
        }
    }

    private static func component(_ t: Double, _ p1: Double, _ p2: Double) -> Double {
        let u = 1 - t
        return 3 * u * u * t * p1 + 3 * u * t * t * p2 + t * t * t
    }

    private static func derivative(_ t: Double, _ p1: Double, _ p2: Double) -> Double {
        let u = 1 - t
        return 3 * u * u * p1 + 6 * u * t * (p2 - p1) + 3 * t * t * (1 - p2)
    }

    /// Progress (y) at time fraction `x`, both nominally 0…1.
    func value(at x: Double) -> Double {
        if x <= 0 { return 0 }
        if x >= 1 { return 1 }
        // Newton first, bisection if it does not converge.
        var t = x
        for _ in 0 ..< 8 {
            let error = Self.component(t, x1, x2) - x
            if abs(error) < 1e-7 { return Self.component(t, y1, y2) }
            let slope = Self.derivative(t, x1, x2)
            if abs(slope) < 1e-7 { break }
            t -= error / slope
        }
        var low = 0.0, high = 1.0
        t = x
        for _ in 0 ..< 64 {
            let current = Self.component(t, x1, x2)
            if abs(current - x) < 1e-7 { break }
            if current < x { low = t } else { high = t }
            t = (low + high) / 2
        }
        return Self.component(t, y1, y2)
    }
}
