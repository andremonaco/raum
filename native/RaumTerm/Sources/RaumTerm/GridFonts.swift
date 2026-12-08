import AppKit
import CoreText

/// The chrome font (`--font-mono`: JetBrains Mono). The web loads it from its
/// own assets, so it is usually not installed system-wide; the package ships
/// the same Regular face as a resource and registers it for this process the
/// first time it is needed. Falls back to the system monospaced font.
@MainActor
enum GridFonts {
    private static var cache: [String: NSFont] = [:]
    private static var registeredBundledFonts = false
    private static var reportedMissingBundle = false

    static func font(family: String, size: CGFloat) -> NSFont {
        let key = "\(family)@\(size)"
        if let cached = cache[key] { return cached }
        let resolved = lookup(family: family, size: size)
            ?? (registerBundledFonts() ? lookup(family: family, size: size) : nil)
            ?? NSFont.monospacedSystemFont(ofSize: size, weight: .regular)
        cache[key] = resolved
        return resolved
    }

    private static func lookup(family: String, size: CGFloat) -> NSFont? {
        let descriptor = NSFontDescriptor(fontAttributes: [.family: family])
            .addingAttributes([.traits: [NSFontDescriptor.TraitKey.weight: NSFont.Weight.regular]])
        if let font = NSFont(descriptor: descriptor, size: size),
           font.familyName?.caseInsensitiveCompare(family) == .orderedSame
        {
            return font
        }
        return NSFont(name: family, size: size)
    }

    /// Registers the bundled fonts once. False when none could be found.
    private static func registerBundledFonts() -> Bool {
        if registeredBundledFonts { return true }
        guard let bundle = resourceBundle() else {
            // A damaged install: the chrome falls back to the system font.
            if !reportedMissingBundle {
                reportedMissingBundle = true
                NSLog("%@", "RaumTerm: error: the chrome font bundle RaumTerm_RaumTerm.bundle is missing; "
                    + "the grid's chrome uses the system monospaced font")
            }
            return false
        }
        let urls = ["woff2", "ttf", "otf"].flatMap {
            bundle.urls(forResourcesWithExtension: $0, subdirectory: nil) ?? []
        }
        guard !urls.isEmpty else { return false }
        for url in urls {
            CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)
        }
        registeredBundledFonts = true
        return true
    }

    /// The package's resource bundle, looked up without `Bundle.module` (whose
    /// accessor traps when the bundle is missing): next to this library, then
    /// in the host app's resources.
    private static func resourceBundle() -> Bundle? {
        let name = "RaumTerm_RaumTerm.bundle"
        var candidates: [URL] = []
        var info = Dl_info()
        if dladdr(#dsohandle, &info) != 0, let path = info.dli_fname {
            let library = URL(fileURLWithPath: String(cString: path)).resolvingSymlinksInPath()
            candidates.append(library.deletingLastPathComponent().appendingPathComponent(name))
            // Inside a framework or an app's Frameworks directory.
            candidates.append(
                library.deletingLastPathComponent().deletingLastPathComponent()
                    .appendingPathComponent("Resources").appendingPathComponent(name))
        }
        if let resources = Bundle.main.resourceURL {
            candidates.append(resources.appendingPathComponent(name))
        }
        for url in candidates where FileManager.default.fileExists(atPath: url.path) {
            if let bundle = Bundle(url: url) { return bundle }
        }
        return nil
    }
}
