import GhosttyTerminal
import ObjectiveC
@testable import RaumTerm
import XCTest

/// `GhosttyText.rawSurface` reads the package's private `surface` property
/// by reflection. This pins the shape it relies on, so a package upgrade
/// that renames the field fails here instead of silently losing search
/// counts and row links. (A Swift class's stored properties are visible to
/// the Objective-C runtime as ivars on Apple platforms.)
final class SurfaceReflectionTests: XCTestCase {
    func testTheTerminalSurfaceKeepsItsCSurfaceInAFieldNamedSurface() {
        var count: UInt32 = 0
        guard let ivars = class_copyIvarList(TerminalSurface.self, &count) else {
            return XCTFail("no fields visible")
        }
        defer { free(ivars) }
        let names = (0 ..< Int(count)).compactMap { ivar_getName(ivars[$0]).map { String(cString: $0) } }
        XCTAssertTrue(names.contains("surface"), "fields: \(names)")
    }
}
