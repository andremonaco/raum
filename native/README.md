# Native terminal grid

raum's terminal grid is native macOS views above the webview. This directory
holds the native side; this file says what exists and how the pieces talk.

## Why

The webview could not deliver both things raum needs from a terminal: speed
and sharp text. xterm.js, the web terminal raum used before, parsed every byte
on the UI thread and grew to gigabytes over long sessions; the WebGPU engines
that fix the speed rasterize text themselves and look soft on non-Retina
displays. Ghostty's own renderer (Metal + CoreText) gives both, but only as a
native view.

A native view inside a web layout has one inherent weakness: it has to follow
the layout from another process, and anything that moves (maximize, splits,
drags) shows the seam. So the grid itself — frames, headers, dividers, motion —
is native too. The sidebar, top bar, settings and dialogs stay web.

## What exists

`RaumTerm/` is a Swift package built into `libRaumTerm.dylib`. The Rust backend
loads it at runtime (`src-tauri/src/native_term.rs`). The library is required:
when it is missing or does not load, raum shows a full-window error screen
that says the installation is damaged and to reinstall (`native_grid_status`,
contract 9 in `PLAN.md`). There is no web terminal to fall back to; the tmux
sessions keep running and come back after the reinstall.

Build and test it with:

```
task native:zig     # once: the pinned Zig, into native/ghostty/.build/zig
task native:ghostty # Ghostty from source (both run first by the two below)
task native:build   # swift build -c release --build-system swiftbuild --package-path native/RaumTerm
                    #   --force-resolved-versions --disable-keychain
task native:test    # swift test, same flags
```

`task dev` and `task build` build it first; `task test:all` runs its tests.
It needs Xcode 26 or newer (the package declares swift-tools-version 6.2)
and Zig 0.15.2 for Ghostty, which is built from source (see "Ghostty, built
from source" below); without that Zig the tasks stop and say
`task native:zig`.

The library draws the whole terminal grid as one native view above the
webview: every pane's frame, header, tabs and header buttons, the dividers, and
a Ghostty terminal for every agent and shell tab that has a session. Only a tab
without a session yet is drawn by the web, under the grid's see-through body.

| Concern | How it works |
| --- | --- |
| Layout | The web layout store owns it. The frontend (`frontend/src/lib/nativeGrid.ts`) publishes a snapshot on every change; the grid renders it. |
| Motion | A snapshot can carry a duration and easing. The grid moves frame, header, tabs and terminal together in one animation, and refits each terminal once: before a grow, after a shrink. |
| Output | The tmux bridge hands each chunk straight to the grid, keyed by session. It never crosses into the webview. |
| Input and size | The grid reports typed bytes and grid-size changes as events; Rust writes them to the session and resizes its tmux window. |
| Interaction | Clicks, tab changes, header buttons, divider drags, pane and tab drags and renames are reported as events; the frontend applies them with the layout store's functions. |
| Web overlays | The frontend hit-tests for web elements painted over the grid. Opaque ones become cut-outs; translucent ones (a dialog backdrop) become native tints. Both pass clicks through. |
| Shortcuts | A local event monitor hands Command chords back to the web keymap, except those a terminal keeps (copy, paste, select all, line editing). |
| Parking | A pane hidden for 30 s gives up its native terminal and stops receiving output; it is recreated and repainted when shown. |

On the web side each tab has a `TerminalPane` (`terminal-pane.tsx`): it draws
no terminal and receives no output, but it owns spawn, reattach and recovery
and the web overlays over the native body (find box, in-pane menu, exit and
recovery overlays).

`PLAN.md` has the contracts between the three sides and what is left to build.

## Build, bundle, CI

The build produces the library and two resource bundles, and all three ship:

| | Development | Release `.app` |
| --- | --- | --- |
| Built by | `task native:build` (first step of `task dev`) | `task native:stage` (first step of `task build`; `release.yml`) |
| Library | `RaumTerm/.build/out/Products/Release/libRaumTerm.dylib` | `Contents/Frameworks/libRaumTerm.dylib` |
| `RaumTerm_RaumTerm.bundle` (chrome font) | beside the library | `Contents/Resources/` |
| `GhosttyKit_GhosttyTerminal.bundle` (shell integration, terminfo) | beside the library | `Contents/Resources/` |
| Signature | ad hoc (the linker's) | the app's Developer ID: Tauri signs the library before the app; the bundles hold no code and are sealed by the app's signature |

- **Swift Build is required.** Every task builds with
  `--build-system swiftbuild`. Its generated `Bundle.module` looks in the
  app's `Contents/Resources` first. The older native build system's looks
  in the `.app` root (code signing does not allow content there) and then
  in the build machine's `.build`, and traps. `GhosttyTerminal` calls
  `Bundle.module` when it starts a terminal, so the wrong accessor would crash
  the released app; `native:stage` refuses a library without Swift Build's,
  and one whose generated accessor (read from Swift Build's derived sources)
  does not look in `Contents/Resources` first.
- **Pinned dependencies.** `RaumTerm/Package.resolved` is committed, and
  every task passes `--force-resolved-versions`: a build uses exactly those
  versions and fails when the file is missing or no longer matches
  `Package.swift`, instead of resolving afresh. After changing the package's
  dependencies, run `swift package resolve --package-path native/RaumTerm`
  (or `update`) and commit the file. It pins only `MSDisplayLink`:
  Ghostty is a local package (below), which SwiftPM does not pin. The
  tasks also pass `--disable-keychain`: the dependencies are public, and a
  keychain lookup that cannot be answered (a headless shell) makes a
  successful build exit 1.
- **Staging.** `task native:stage [NATIVE_ARCH=arm64|x86_64]` builds for that
  architecture (default: this Mac), refuses a `Package.resolved` that pins a
  remote `libghostty-spm` (whose manifest would download the prebuilt
  Ghostty), copies the three products to
  `RaumTerm/.build/bundle/`, checks the architecture and the accessor, and
  writes `tauri.native.conf.json` there. A cross build uses its own scratch
  directory, `RaumTerm/.build/cross-<arch>/` (Swift Build names one product
  directory for every architecture), so it never replaces the development
  library. `task build NATIVE_ARCH=x86_64` builds the app for that
  architecture too (`--target x86_64-apple-darwin`; needs `rustup target add
  x86_64-apple-darwin`). `cargo tauri build --config` merges
  it over `tauri.conf.json`: the library goes into `bundle.macOS.frameworks`
  (copied to `Contents/Frameworks` and signed inside-out with the app), the
  two bundles into `bundle.macOS.files` (copied to `Contents/Resources`).
  It is an overlay, not part of `tauri.conf.json`, because tauri-build
  checks every `frameworks` dylib on every macOS cargo build, so `task
  check`, `clippy`, `test:rust` and rust-analyzer would fail whenever the
  Swift library has not been built.
- **Runtime lookup.** A release build of raum loads the library only from
  its own bundle (`Contents/Frameworks`, after checking that the Ghostty
  resource bundle is in `Contents/Resources`); no environment variable and
  no source-tree path can choose the code a shipped app loads. Only debug
  builds honour `RAUM_NATIVE_TERM_DYLIB` and, when not running from a
  bundle, the package's build output. `PLAN.md`, "Clarifications
  (native-build)", has the exact rule.
- **Load check.** `task native:load [LIB=…] [NATIVE_ARCH=…]` builds a small
  C program for that architecture that `dlopen`s the library (default: the
  staged one), resolves the functions `native_term.rs` requires and calls
  `raum_grid_feed` once. An x86_64 library on Apple silicon runs under
  Rosetta.
- **CI.** The `native` job (macOS 26 image, Xcode pinned by
  `XCODE_VERSION` in `ci.yml`) builds the package in release, runs its
  tests, stages it for arm64 and x86_64 and loads each staged library. On a
  pull request it runs only when `native/`, the Taskfile or `ci.yml`
  changed. The release workflow's macOS jobs (same image and Xcode) stage
  and load the library before `tauri-action`, which only builds, signs and
  notarizes. Before anything is uploaded they verify `raum.app`: library
  present and of the right architecture, both bundles present, the bundled
  library loads, `codesign --verify --deep --strict`, the library signed by
  the release team with a secure timestamp, and Gatekeeper accepting the
  app. Started by hand with `dry_run`, the release workflow does all of this
  for a branch and keeps the DMGs as workflow artifacts. SwiftPM's
  dependency state (the `MSDisplayLink` checkout) is cached; build products
  are not. Ghostty is built from source in both workflows; CI caches that
  build, the release does not (next section).
- **Formatting.** `swift-format` ships with Xcode, but the package does not
  follow its style yet (about 700 findings with a 4-space, 120-column
  configuration), so `task fmt` and `check:all` leave Swift alone. Adopting
  it is a one-time reformat plus a committed `.swift-format`.

## Ghostty, built from source

`RaumTerm/Package.swift` depends on `libghostty-spm` as a local package,
`native/ghostty/.build/libghostty-spm`, which `task native:ghostty` builds
from pinned source (`native/ghostty/build.sh`). Nothing prebuilt is
downloaded by SwiftPM, CI or the release. Until December 2026 SwiftPM
downloaded `GhosttyKit.xcframework.zip` from that project's GitHub release
`upstream.1.3.1-3`, built by its CI.

**Pins** — all in `native/ghostty/pins.env`, the only place to change them:

| Input | Pin | Checked |
| --- | --- | --- |
| Ghostty | 1.3.1, commit `332b2aefc6e7…` (tag `v1.3.1`) | the commit after a shallow fetch, then `GHOSTTY_TREE_SHA256` |
| `libghostty-spm` | 1.5.2, commit `4a92e0102ba1…` | the same, `LIBGHOSTTY_SPM_TREE_SHA256`; its `Ghostty.ref` and `Ghostty.version` must name the Ghostty pin |
| Zig | 0.15.2 | sha256 of the official macOS tarball (from ziglang.org's `index.json`) before unpacking; `zig version` before every build |
| Ghostty's dependencies | Ghostty's `build.zig.zon` files | Zig's package hashes (over the unpacked files), checked by `zig build` when it fetches them |

A tree sha256 is `git ls-files -z | xargs -0 shasum -a 256 | shasum -a 256`
over a fresh checkout. It does not rest on git's SHA-1, and unlike a GitHub
source archive (whose bytes GitHub does not promise to keep stable) it does
not depend on how the files were transported.

**The build** uses `libghostty-spm`'s own scripts at the pinned commit, the
steps its CI used for the prebuilt binary:

1. Fetch both sources fresh and check them (above).
2. Apply `Patches/ghostty` 0001–0014 (`Script/apply-patches.sh`). They add
   the host-managed IO backend raum's terminals use, install a static
   `libghostty.a` on Darwin, turn off the inspector and custom shaders, fix
   Metal texture storage, libc++ availability, scroll remainders and
   `free_text`, suppress replay responses, use `zig ar` for archives, and
   add iOS/visionOS support. Apply raum's `optional-libintl.patch` after
   this stack so Ghostty only links GNU libintl on Darwin if i18n is enabled.
3. `Script/build-platform.sh <ghostty> macos`: per architecture `zig build
   -Doptimize=ReleaseFast -Dapp-runtime=none -Demit-exe=false
   -Demit-xcframework=false -Demit-macos-app=false -Demit-docs=false
   -Dsentry=false -Dcustom-shaders=false -Dinspector=false -Di18n=false
   -Dtarget=aarch64-macos|x86_64-macos` (`Script/build-ghostty.sh`, which
   also adds a libc++ compatibility object), then `lipo`.
4. `Script/merge-xcframework.sh`: `xcodebuild -create-xcframework` with
   `ghostty.h` and its module map, then `Script/verify-xcframework.sh`.
5. The package: `libghostty-spm`'s files at the pinned commit with
   `Package.local.swift` as `Package.swift` (binary target
   `BinaryTarget/GhosttyKit.xcframework`), the xcframework,
   `.raum-build-info` (commits, Zig, Xcode, Metal, sha256 of `libghostty.a`)
   and `.raum-build-key`.

An explicit `-Dtarget` builds for the architecture's baseline CPU, not the
build machine's, and Ghostty sets macOS 13.0 as the objects' minimum.
Ghostty's shaders are compiled into the library by Xcode's Metal compiler,
which since Xcode 26 is a separate component (`xcodebuild -downloadComponent
MetalToolchain`). On Xcode 27, Zig 0.15.2 cannot link its build runner
against the SDK (its `libSystem.tbd` names no `arm64-macos`);
`libghostty-spm`'s `Script/support/xcode27-sdk-overlay.sh` then points the
build at a patched copy of the SDK's `usr/lib`, and does nothing on other
Xcodes.

**Binary files from `libghostty-spm`.** Its tree and patches hold three.
Patch 0003 commits `src/build/framegen/framedata.compressed` (86,722 bytes,
the frames of the `+boo` animation) so the build need not run Ghostty's
`framegen` tool. Every build checks (`native/ghostty/check-framedata.py`)
that it inflates to exactly Ghostty's 235 `frames/*.txt` joined the way
`framegen` joins them; with zlib 1.2.12 it also recompresses
byte-identically. The other two are the resource bundle's compiled terminfo
entries (below). Ghostty's own tree carries its upstream binary assets
(fonts, icons, test data); the fonts it embeds are listed under Licences.

**When it rebuilds.** The build key is a sha256 over `pins.env`, `build.sh`,
the libintl patch, the notice generator, its manifest and licence texts,
and the selected Xcode's version and build number (read from its
`version.plist`). While it matches the package's `.raum-build-key`, `task
native:ghostty` returns in well under a second; it runs first in
`native:build`, `native:test` and `native:stage`. Otherwise it
rebuilds: about 3 minutes on an M3 Pro (most of it one single-threaded
LLVM compile of Ghostty's Zig code per architecture), at most 1.2 GB of
memory and about 1 GB of disk while it runs. It leaves the package (41 MB),
Zig's fetched dependency sources (about 320 MB, kept for the next build),
the patched sources and the log in
`native/ghostty/.build/work`, and the 400 MB Zig. Without the pinned Zig or
the Metal Toolchain it stops and prints the install command.

**Cached, not committed.** The built xcframework is 39 MB. Committing
it would add that to the history at every bump and put a binary back into
the repository that no checkout built. CI caches the package under the
build key described above, with an exact match and a save right after the
build. The release builds Ghostty in each build job.

**What the package holds.** raum uses two of its products:

- `GhosttyKit`: `@_exported import libghostty`, the C API of the
  xcframework (`ghostty.h`, module `libghostty`), used directly for reading
  a terminal's text and for keybind checks in the tests.
- `GhosttyTerminal`: the Swift layer (AppKit view, input, host-managed IO)
  and the resource bundle `GhosttyKit_GhosttyTerminal.bundle`:
  `libghostty-spm`'s own MIT bash and zsh shell integration (a rewrite;
  upstream Ghostty's derives from Kitty and is GPL-3.0), `bash-preexec.sh`
  (MIT, with its licence) and the compiled `xterm-ghostty` / `ghostty`
  terminfo entries. Those two are `libghostty-spm`'s files, not compiled
  here: `tic -x` over the terminfo source of the pinned Ghostty (printed by
  its `src/terminfo/` code) gives byte-for-byte the same layout and the same
  capabilities except one, `Se` (`\E[2 q` in Ghostty 1.3.1, `\E[0 q` in the
  package, which took its entry from a later Ghostty). raum never reads
  them: its terminals use the host-managed IO backend, so no shell runs
  under `TERM=xterm-ghostty` and the shell integration is not injected
  either. The bundle is still required, because `GhosttyTerminal` opens it
  when it starts.

`GhosttyTheme` (485 iTerm2-Color-Schemes themes, MIT) and `ShellCraftKit`
are declared by the package but not built for raum. Its one dependency,
`MSDisplayLink` 2.2.1 (MIT), is Swift source pinned in `Package.resolved`.

**Licences and `THIRD-PARTY-NOTICES`.** `libghostty-spm` and Ghostty are
MIT. `libghostty.a` also links code and embeds data under other licences:

| Component | Licence |
| --- | --- |
| libxev, zig-objc, uucode, libvaxis, zf, zigimg, Zig's std and compiler-rt | MIT |
| Unicode Character Database tables (via uucode) | Unicode-3.0 |
| z2d (sprite drawing) | MPL-2.0 |
| FreeType | FreeType License (FTL; dual with GPL-2.0, FTL chosen) — requires a credit |
| libpng | libpng License v2 |
| zlib | zlib License |
| Oniguruma | BSD-2-Clause |
| Highway | BSD-3-Clause (dual with Apache-2.0) |
| simdutf (vendored in Ghostty) | MIT (dual with Apache-2.0) |
| UTF8-CPP | BSL-1.0 |
| Wuffs | MIT (dual with Apache-2.0) |
| JetBrains Mono (embedded variable fonts; also the chrome font in `RaumTerm_RaumTerm.bundle`) | OFL-1.1 |
| Nerd Fonts Symbols Only (embedded) | MIT; its glyphs come from icon sets with their own licences |
| Spleen 8x16 (embedded bitmap font) | BSD-2-Clause |

`raum.app/Contents/Resources/THIRD-PARTY-NOTICES` carries these licences.
`native/ghostty/notices.py` generates the file from the build:

- **`native:ghostty`** builds with `zig build --verbose` and passes the log to
  `notices.py ghostty`. Every path a library compile uses, every member of
  `libghostty.a` and every resource file embedded in it (checked by content)
  must be claimed by an entry in `native/ghostty/notices.json`, or the build
  fails; so do a missing licence file and a component the manifest calls
  unshipped that the build does compile or embed (glad, Wuffs' test images).
  The texts come from the pinned sources. Where those lack them (simdutf as
  vendored by Ghostty, z2d's and uucode's packaged sources), the texts are in
  `native/ghostty/licenses/`, checked by their upstream git blob hash, and an
  anchor file pins them to the source version they belong to. Output:
  `THIRD-PARTY-NOTICES(.json)` in the local package.
- **`native:stage`** runs `notices.py app`: it adds the Swift packages pinned
  in `RaumTerm/Package.resolved` (each checkout must be at that revision and
  have a licence file) and refuses a font in the staged bundles that no entry
  claims, then writes `THIRD-PARTY-NOTICES` into the overlay's
  `bundle.macOS.files`. The release's verify step fails if it is missing.

raum builds Ghostty with `-Di18n=false` and patches its Darwin build to
skip GNU libintl with that option. `ghostty_translate` returns its input.
raum never calls it and ships no Ghostty translations. raum supplies
`LANG` at app startup. If Ghostty initializes without `LANG`, its
`LANGUAGE` fallback uses macOS's BCP-47 locale names, such as
`de-DE.UTF-8`. Staging and release verification check the
linked `libRaumTerm.dylib` for libintl symbols and dylib dependencies.

**Moving a pin.**

1. Pick a `libghostty-spm` commit (a tag) and read its diff since the
   current one, above all `Patches/`, `Script/` and `Package.local.swift`.
   Its `Ghostty.ref` / `Ghostty.version` give the Ghostty pin; its
   `.github/workflows/build.yml` gives the Zig version (which must match
   Ghostty's `minimum_zig_version`).
2. In fresh checkouts of both commits, run
   `git ls-files -z | xargs -0 shasum -a 256 | shasum -a 256` for the tree
   sha256s. For a new Zig, take both macOS `shasum` values from
   `https://ziglang.org/download/index.json`.
3. Update `pins.env`, then `task native:zig`, `task native:ghostty`,
   `task native:test`, and `swift package resolve --package-path
   native/RaumTerm` if `MSDisplayLink`'s requirement moved. Commit
   `pins.env` (and `Package.resolved`).

**Comparison before disabling i18n** (measured 2026-12-02 on Xcode 27.2,
against the former `upstream.1.3.1-3` prebuilt macOS slice):

- `ghostty.h` and the module map are byte-identical.
- Per architecture, the same 171 archive members, the same exported
  symbols (2,821 arm64, 3,083 x86_64; the 98 `ghostty_*` functions among
  them), the same undefined symbols, every object `minos` 13.0.
- In Ghostty's own compilation unit the code differs by one instruction:
  the length of the embedded Metal shader library, which Xcode 27.2's Metal
  compiler makes 112 bytes longer than the one in the prebuilt binary
  (built with Xcode 16). The other 170 objects have byte-identical code on
  arm64; on x86_64 five highway objects differ only in RIP-relative offsets,
  because highway's `__FILE__` strings carry the build directory. The rest
  of the difference is build paths in debug information.
- A snapshot of `RaumTerm` built against each: `swift test` runs the same
  288 tests with the same outcome, and `libRaumTerm.dylib` (arm64) is
  11,343,712 bytes instead of 11,341,312, `minos` 26.0 in both, with the same
  exported symbols (the nine `raum_grid_*` among them) and the same linked
  libraries; `task native:load` loads it.

A build here embeds the build directory in those `__FILE__` strings, so a
locally built library names the local path; releases are built by CI, whose
paths name only the runner's workspace.

## Before this ships

Done:

- **Built by the task runner.** `task dev`, `task build` and `task test:all`
  build or test the library.
- **Bundled.** `task build` and the release workflow put the library in
  `Contents/Frameworks` and its two resource bundles in
  `Contents/Resources`, signed with the app (see above).
- **In CI.** Built, tested, staged and loaded for both architectures on
  every PR that touches it, with a pinned Xcode.
- **Runtime lookup in the bundle.** `native_term.rs` follows the rule in
  `PLAN.md`: a release build loads only its bundled library.
- **Pinned Swift dependencies.** `Package.resolved` pins `MSDisplayLink`
  2.2.1 at `ac406db`; every build follows it strictly (see above).
- **Ghostty built from source.** Pinned by commit and file checksum, with a
  pinned, checksum-verified Zig, in development, CI and the release; no
  prebuilt Ghostty is downloaded (see above).

Left:

- **The first real release.** Signing, notarization and the release
  workflow's verify step have not run yet. Run the release workflow by hand
  with `dry_run` first, launch both DMGs it keeps (the x64 one on an Intel
  Mac or under Rosetta) on a clean Mac and open an agent pane.
- **Third-party notices beyond the native library.** `THIRD-PARTY-NOTICES`
  covers `libRaumTerm.dylib` and its bundles only; the Rust crates and the
  web frontend's packages and fonts in `raum.app` have no notice file yet.
- **Ghostty's embedding API is not stable.** Pin the version and expect breaks
  on upgrade.
