// swift-tools-version: 6.2
import PackageDescription

// The native terminal grid for raum.
//
// A small dynamic library that draws raum's terminal grid — pane frames,
// headers, tabs, dividers and a Ghostty terminal per session — inside raum's
// window, above the webview. raum's Rust backend loads it at runtime and
// drives it through the C functions in `GridABI.swift`.
let package = Package(
    name: "RaumTerm",
    // raum's minimum (`minimumSystemVersion` in `src-tauri/tauri.conf.json`).
    platforms: [.macOS(.v26)],
    products: [
        .library(name: "RaumTerm", type: .dynamic, targets: ["RaumTerm"]),
    ],
    dependencies: [
        // Ghostty's renderer and input handling as an AppKit view:
        // libghostty-spm 1.5.2's Swift layer over a GhosttyKit.xcframework
        // built here from pinned Ghostty source. `task native:ghostty`
        // (native/ghostty/build.sh, pins in native/ghostty/pins.env) creates
        // this local package; every native task runs it first. Nothing
        // prebuilt is downloaded. The directory name is the package identity
        // the products below refer to.
        .package(path: "../ghostty/.build/libghostty-spm"),
    ],
    targets: [
        .target(
            name: "RaumTerm",
            dependencies: [
                .product(name: "GhosttyTerminal", package: "libghostty-spm"),
                // The C API itself, for what the Swift wrapper does not
                // expose: reading a terminal's text (search counts, the link
                // under the pointer) and keybind checks in the tests.
                .product(name: "GhosttyKit", package: "libghostty-spm"),
            ],
            // The web chrome's font (`--font-mono`), registered for the grid's
            // header text when it is not installed system-wide.
            resources: [.copy("Resources/JetBrainsMono-Regular.woff2")],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .testTarget(
            name: "RaumTermTests",
            dependencies: [
                "RaumTerm",
                .product(name: "GhosttyKit", package: "libghostty-spm"),
            ],
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
    ]
)
