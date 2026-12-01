// swift-tools-version: 6.2
import PackageDescription

// Native terminal views and the native terminal grid for raum.
//
// A small dynamic library that hosts Ghostty terminal views — and the grid
// that frames them (pane frames, headers, tabs, dividers) — inside raum's
// window, above the webview. raum's Rust backend loads it at runtime and
// drives it through the C functions in `RaumTerm.swift` (per pane) and
// `GridABI.swift` (the grid).
let package = Package(
    name: "RaumTerm",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "RaumTerm", type: .dynamic, targets: ["RaumTerm"]),
    ],
    dependencies: [
        // Ghostty's renderer and input handling as an AppKit view. Ships a
        // prebuilt libghostty; a production build should compile Ghostty
        // from source instead of trusting this binary.
        .package(url: "https://github.com/Lakr233/libghostty-spm.git", exact: "1.5.2"),
    ],
    targets: [
        .target(
            name: "RaumTerm",
            dependencies: [.product(name: "GhosttyTerminal", package: "libghostty-spm")],
            // The web chrome's font (`--font-mono`), registered for the grid's
            // header text when it is not installed system-wide.
            resources: [.copy("Resources/JetBrainsMono-Regular.woff2")],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .testTarget(
            name: "RaumTermTests",
            dependencies: ["RaumTerm"],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
