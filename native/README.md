# Native terminal grid

raum is moving its terminal grid out of the webview and into native macOS
views. This directory holds the native side. The work is in progress; this file
says what exists, how the pieces talk, and what is left.

## Why

The webview could not deliver both things raum needs from a terminal: speed
and sharp text. xterm.js parses every byte on the UI thread and grew to
gigabytes over long sessions; the WebGPU engines that fix the speed rasterize
text themselves and look soft on non-Retina displays. Ghostty's own renderer
(Metal + CoreText) gives both, but only as a native view.

A native view inside a web layout has one inherent weakness: it has to follow
the layout from another process, and anything that moves (maximize, splits,
drags) shows the seam. So the grid itself — frames, headers, dividers, motion —
is going native too. The sidebar, top bar, settings and dialogs stay web.

## What exists

`RaumTerm/` is a Swift package built into `libRaumTerm.dylib`. The Rust backend
loads it at runtime (`src-tauri/src/native_term.rs`); when the library is not
built, raum runs entirely on the webview path.

Build and test it with:

```
swift build -c release --package-path native/RaumTerm
swift test --package-path native/RaumTerm
```

The library draws the whole terminal grid as one native view above the
webview: every pane's frame, header, tabs and header buttons, the dividers, and
a Ghostty terminal for each agent tab. Shell tabs keep their web terminal; the
grid draws their frame and header and leaves the body see-through.

| Concern | How it works |
| --- | --- |
| Layout | The web layout store owns it. The frontend (`frontend/src/lib/nativeGrid.ts`) publishes a snapshot on every change; the grid renders it. |
| Motion | A snapshot can carry a duration and easing. The grid moves frame, header, tabs and terminal together in one animation, and refits each terminal once: before a grow, after a shrink. |
| Output | The tmux bridge hands each chunk straight to the grid, keyed by session. It never crosses into the webview. |
| Input and size | The grid reports typed bytes and grid-size changes as events; Rust writes them to the session and resizes its tmux window. |
| Interaction | Clicks, tab changes, header buttons, divider drags, pane and tab drags and renames are reported as events; the frontend applies them with the same store functions the web grid used. |
| Web overlays | The frontend hit-tests for web elements painted over the grid. Opaque ones become cut-outs; translucent ones (a dialog backdrop) become native tints. Both pass clicks through. |
| Shortcuts | A local event monitor hands Command chords back to the web keymap, except those a terminal keeps (copy, paste, select all, line editing). |
| Parking | A pane hidden for 30 s gives up its native terminal and stops receiving output; it is recreated and repainted when shown. |

The web terminal is still mounted under each agent pane: it owns spawn,
reattach and recovery. It receives no output while the grid draws the session.

`PLAN.md` has the contracts between the three sides and what is left to build.

## Before this ships

- **Build Ghostty from source.** `RaumTerm` depends on `libghostty-spm`, which
  ships a prebuilt `libghostty`. A release must compile it in CI.
- **Bundle the library.** It is loaded from this directory's build output. It
  has to go into the app bundle, signed, with its resource bundle.
- **Ghostty's embedding API is not stable.** Pin the version and expect breaks
  on upgrade.
- **macOS only.** There is no Linux path for this.
