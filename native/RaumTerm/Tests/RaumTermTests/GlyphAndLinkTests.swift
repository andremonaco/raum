import AppKit
@testable import RaumTerm
import XCTest

/// The harness logos (fully drawn on the drag card at every size, monochrome
/// in the tab), the new tab design in the header, and the links a native
/// terminal opens.
@MainActor
final class GlyphAndLinkTests: XCTestCase {
    private var kinds: [String] { GridGlyphs.kindSVG.keys.sorted() }

    // MARK: Drag card

    func testTheLogoFitsInsideTheCardAtEverySize() {
        let cards = [
            CGSize(width: 1600, height: 900), CGSize(width: 394, height: 594), CGSize(width: 200, height: 60),
            CGSize(width: 120, height: 48), CGSize(width: 50, height: 40), CGSize(width: 30, height: 34),
        ]
        for kind in kinds {
            let viewBox = GridGlyphs.viewBox(kind)
            XCTAssertGreaterThan(viewBox.width, 0, kind)
            XCTAssertGreaterThan(viewBox.height, 0, kind)
            for card in cards {
                let cardRect = CGRect(origin: .zero, size: card)
                let body = GridGeometry.bodyRect(frameSize: card, headerHeight: 33)
                let glyph = DragCardLayout.glyphRect(viewBox: viewBox, body: body.size)
                    .offsetBy(dx: body.minX, dy: body.minY)
                XCTAssertTrue(cardRect.contains(body), "\(kind) \(card)")
                XCTAssertTrue(body.contains(glyph) || glyph.isEmpty, "\(kind) on \(card): \(glyph) outside \(body)")
                // Never stretched: the logo keeps its own aspect ratio.
                if glyph.width > 0 {
                    XCTAssertEqual(glyph.width / glyph.height, viewBox.width / viewBox.height, accuracy: 1e-6, kind)
                }
                XCTAssertLessThanOrEqual(max(glyph.width, glyph.height), DragCardLayout.iconSide + 1e-9)
            }
        }
        // A roomy body shows it at the web's 30 pt, centered.
        let big = DragCardLayout.glyphRect(viewBox: CGSize(width: 18, height: 18), body: CGSize(width: 392, height: 560))
        XCTAssertEqual(big, CGRect(x: 181, y: 265, width: 30, height: 30))
    }

    func testTheCardsLogoSitsInItsBody() throws {
        let pane = GridPaneView(model: GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 0, h: 0), kind: "codex",
                                                activeTabId: "t", tabs: [GridTab(id: "t")]))
        let palette = GridPalette(GridThemeSpec())
        let font = GridFonts.font(family: palette.chromeFontFamily, size: palette.chromeFontSize)
        pane.configure(model: pane.model, chrome: PaneChrome(focused: false, anyFocused: false, maximized: false),
                       palette: palette, font: font)
        for size in [CGSize(width: 394, height: 594), CGSize(width: 90, height: 50)] {
            pane.move(to: CGRect(origin: .zero, size: size), timing: nil)
            pane.setMock(true)
            XCTAssertTrue(pane.bodyFrameInPane.contains(pane.dragGlyphFrame), "\(size)")
        }
    }

    /// CoreSVG reads numbers greedily: `0 012.285` is one flag and `12.285`,
    /// not the flags 0, 1 and the number 2.285, and the arc's arguments no
    /// longer come in sevens. It then drops the rest of the path.
    func testEveryLogosArcsReadTheSameInCoreSVG() throws {
        let number = try NSRegularExpression(pattern: #"[-+]?(?:\d*\.\d+|\d+\.?)(?:[eE][-+]?\d+)?"#)
        for kind in kinds {
            let svg = try XCTUnwrap(GridGlyphs.kindSVG[kind])
            let paths = try NSRegularExpression(pattern: #" d="([^"]*)""#)
                .matches(in: svg, range: NSRange(svg.startIndex..., in: svg))
                .compactMap { Range($0.range(at: 1), in: svg).map { String(svg[$0]) } }
            for path in paths {
                let commands = try NSRegularExpression(pattern: #"[Aa]([^A-Za-z]*)"#)
                    .matches(in: path, range: NSRange(path.startIndex..., in: path))
                for command in commands {
                    let range = try XCTUnwrap(Range(command.range(at: 1), in: path))
                    let args = String(path[range])
                    let count = number.numberOfMatches(in: args, range: NSRange(args.startIndex..., in: args))
                    XCTAssertEqual(count % 7, 0, "\(kind): arc arguments `\(args)`")
                }
            }
        }
    }

    func testTheCodexLogoIsDrawnWholeAndCentered() throws {
        let image = try XCTUnwrap(GridGlyphs.kindIcon("codex", color: .white))
        let side = 60
        let rep = try XCTUnwrap(NSBitmapImageRep(
            bitmapDataPlanes: nil, pixelsWide: side, pixelsHigh: side, bitsPerSample: 8, samplesPerPixel: 4,
            hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
        image.draw(in: CGRect(x: 0, y: 0, width: side, height: side), from: .zero, operation: .sourceOver, fraction: 1)
        NSGraphicsContext.restoreGraphicsState()
        var minX = side, maxX = -1, minY = side, maxY = -1, filled = 0
        for y in 0 ..< side {
            for x in 0 ..< side where (rep.colorAt(x: x, y: y)?.alphaComponent ?? 0) > 0.1 {
                filled += 1
                minX = min(minX, x)
                maxX = max(maxX, x)
                minY = min(minY, y)
                maxY = max(maxY, y)
            }
        }
        // The mark spans its view box and is centered in it.
        XCTAssertLessThanOrEqual(abs(minX - (side - 1 - maxX)), 2)
        XCTAssertLessThanOrEqual(abs(minY - (side - 1 - maxY)), 2)
        XCTAssertGreaterThan(maxX - minX, side * 9 / 10)
        XCTAssertGreaterThan(filled, side * side / 2, "a filled mark, not a few stray lines")
    }

    func testTabLogosAreMonochrome() {
        let source = ##"<svg><path fill="#d97757" d="M0 0"/><path fill="none" d="M1 1"/><path d="M2 2" fill="url(#g)"/></svg>"##
        XCTAssertEqual(
            GridGlyphs.monochromeSVG(source),
            ##"<svg><path fill="currentColor" d="M0 0"/><path fill="none" d="M1 1"/><path d="M2 2" fill="currentColor"/></svg>"##)
        for kind in ["claude-code", "codex"] {
            let mono = GridGlyphs.monochromeSVG(GridGlyphs.kindSVG[kind] ?? "")
            XCTAssertFalse(mono.contains("#d97757"), kind)
            XCTAssertFalse(mono.contains("fill=\"url("), kind)
        }
    }

    // MARK: Header

    func testAnOnlyTabIsAPlainTitleAndSeveralAreChips() throws {
        let host = NSView(frame: CGRect(x: 0, y: 0, width: 1000, height: 800))
        let grid = GridView(emit: { _ in })
        host.addSubview(grid)
        defer { grid.tearDown() }
        grid.apply(GridSnapshot(
            bounds: CSSRect(x: 0, y: 100, width: 800, height: 600), gap: 6,
            panes: [
                GridPane(id: "a", rect: LayoutRect(x: 0, y: 0, w: 5000, h: 10000), kind: "claude-code",
                         activeTabId: "t", tabs: [GridTab(id: "t", label: "fix", state: "working")]),
                GridPane(id: "b", rect: LayoutRect(x: 5000, y: 0, w: 5000, h: 10000), kind: "codex",
                         activeTabId: "u", tabs: [GridTab(id: "u", label: "one"), GridTab(id: "v", label: "two")]),
            ]))
        let solo = try XCTUnwrap(grid.paneView("a")?.headerView.tabView("t"))
        XCTAssertLessThan(solo.frame.width, HeaderLayout.tabMinWidth, "hugs its title")
        XCTAssertEqual(solo.frame.width, solo.contentWidth)
        XCTAssertEqual(solo.layer?.backgroundColor?.alpha ?? 0, 0, accuracy: 1e-6, "no chip")
        let chip = try XCTUnwrap(grid.paneView("b")?.headerView.tabView("u"))
        XCTAssertGreaterThanOrEqual(chip.frame.width, HeaderLayout.tabMinWidth)
        XCTAssertGreaterThan(chip.layer?.backgroundColor?.alpha ?? 0, 0, "a chip")
    }

    // MARK: Links

    func testOnlyWebAndMailLinksOpen() {
        XCTAssertEqual(LinkPolicy.openableURL("https://example.com/a?b=c")?.absoluteString, "https://example.com/a?b=c")
        XCTAssertNotNil(LinkPolicy.openableURL("http://localhost:3000"))
        XCTAssertNotNil(LinkPolicy.openableURL("HTTPS://EXAMPLE.COM"))
        XCTAssertNotNil(LinkPolicy.openableURL("mailto:someone@example.com"))
        XCTAssertNotNil(LinkPolicy.openableURL("  https://example.com  "), "trimmed")
        XCTAssertNil(LinkPolicy.openableURL("file:///etc/passwd"))
        XCTAssertNil(LinkPolicy.openableURL("javascript:alert(1)"))
        XCTAssertNil(LinkPolicy.openableURL("ssh://host"))
        XCTAssertNil(LinkPolicy.openableURL("x-apple.systempreferences:"))
        XCTAssertNil(LinkPolicy.openableURL("https://"), "no host")
        XCTAssertNil(LinkPolicy.openableURL("mailto:"))
        XCTAssertNil(LinkPolicy.openableURL(""))
        XCTAssertNil(LinkPolicy.openableURL("example.com"), "no scheme")
    }

    func testATerminalLinkOpensInTheBrowser() {
        let opener = TerminalLinkOpener()
        var opened: [URL] = []
        opener.open = { opened.append($0) }
        opener.terminalDidRequestOpenURL("https://raum.dev", kind: .unknown)
        opener.terminalDidRequestOpenURL("file:///tmp/x", kind: .text)
        opener.terminalDidRequestOpenURL("mailto:a@b.c", kind: .text)
        XCTAssertEqual(opened.map(\.absoluteString), ["https://raum.dev", "mailto:a@b.c"])
    }
}
