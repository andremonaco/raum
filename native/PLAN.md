# Native grid: build plan

This is the working plan for moving raum's terminal grid to native macOS views.
`README.md` next to this file explains why and what already exists; read it
first. This file says what gets built, in what order, by whom, and the
contracts the pieces must meet so they can be built in parallel.

## Goal

Maximize, restore, splits and pane switches must feel like a native app: one
view hierarchy, one animation, no layer trailing another. Today the terminal is
native but its frame, header and tabs are web, so every transition is two
layers animating in parallel across a process boundary. That seam is what
"feels cheap", and matching curves does not remove it.

So the pane **frame, header, tabs and dividers are drawn natively**, in the
same view hierarchy as the terminal, and animate with it in one transaction.

## Scope of this build (wave 1 and 2)

In scope:

- A native grid view that renders every pane of the active layout from a
  snapshot and animates between snapshots.
- Native frame, header, tab strip and header buttons for every pane.
- Native dividers that resize panes.
- The split-tree layout model ported to Rust (`raum-core`), with tests.
- The web grid's chrome hidden while the native grid is active. Web keeps the
  pane *bodies* that are still web (shell terminals, and the idle xterm under
  agent panes) and every in-pane overlay.

Not in this build (later waves, listed at the end): the backend owning layout
state, native drag-and-drop of panes, removing the web terminal under agent
panes, shell panes on native terminals.

## Architecture

```
web layout store ──snapshot──▶ Rust (native_term.rs) ──JSON──▶ Swift GridView
        ▲                                                         │
        └────────────── events (focus, close, …) ◀────────────────┘
```

- The **web layout store stays the owner of layout state in this build**. It
  already has ~70 tested operations. It publishes a snapshot whenever layout,
  tabs, focus, maximize, labels, agent state or theme change.
- **Rust forwards** the snapshot to the native library and forwards native
  events back as the Tauri event `native-grid:event`.
- **Swift renders** the snapshot. It owns no layout logic: it converts layout
  units to points, draws, animates, and reports what the user did.
- The Rust layout model built in this wave is the foundation for the backend
  taking over ownership later. It is not wired in yet.

## Contract 1: grid snapshot (web → Rust → Swift)

JSON, sent whole on every change. Unknown keys are ignored on both sides.

```jsonc
{
  // The grid canvas in CSS pixels from the top-left of the window content.
  "bounds": { "x": 320, "y": 76, "width": 2190, "height": 1228 },
  "gap": 6,                         // px between panes (CSS --pane-gap)
  "maximized": null,                // pane id, or null
  "focused": "cell-3",              // pane id, or null
  // How to get from the previous snapshot to this one. null = no animation
  // (divider drag, window resize, first snapshot).
  "animate": { "durationMs": 160, "easing": [0.2, 0.8, 0.2, 1] },
  "panes": [
    {
      "id": "cell-3",
      // Layout units: 0..10000 on both axes, relative to `bounds`.
      "rect": { "x": 0, "y": 0, "w": 5000, "h": 10000 },
      "kind": "claude-code",        // "shell" | "claude-code" | "codex" | "opencode"
      "visible": true,              // false: keep state, draw nothing
      "activeTabId": "tab-7",
      "tabs": [
        {
          "id": "tab-7",
          "sessionId": "raum-claude-…",   // null until spawned
          "label": "Working status check",
          "state": "working",       // "idle" | "working" | "waiting" | "completed" | "errored"
          "unread": false,
          // true: body is a native Ghostty terminal owned by the grid.
          // false: body is web; the grid draws no body and passes clicks through.
          "nativeBody": true
        }
      ]
    }
  ],
  "dividers": [
    {
      "id": "0/1",                  // stable for the same boundary
      "orientation": "vertical",    // the line is vertical; it moves left/right
      "rect": { "x": 4970, "y": 0, "w": 60, "h": 10000 },  // hit area, layout units
      "path": [0],                  // split-node path in the tree
      "index": 0                    // boundary index within that node
    }
  ],
  "theme": {
    "canvas": "#0e0e10",            // behind the panes
    "pane": "#131316",              // pane fill
    "border": "#26262b",
    "borderFocused": "#3a3a44",
    "headerText": "#e6e6e6",
    "headerTextMuted": "#8b8b96",
    "tabActive": "#1e1e23",
    "tabHover": "#19191d",
    "accent": "#7aa2f7",
    "stateWorking": "#…", "stateWaiting": "#…", "stateCompleted": "#…", "stateErrored": "#…",
    "radius": 8,
    "headerHeight": 28,
    "chromeFontFamily": "JetBrains Mono",
    "chromeFontSize": 12,
    // Added by grid-bridge (optional; fallbacks below). The web rules are
    // `.pane-drag-handle` and the `.leaf-frame.pane-selected .pane-drag-handle …`
    // overrides in `frontend/src/styles.css`.
    "header": "#…",                 // header fill (unfocused pane), `--surface-raised`
    "headerBorder": "#…",           // 1 px line under the header, `--border-subtle`
    "headerFocused": "#…",          // focused pane's header fill (luminance inversion), `--foreground`
    "headerTextFocused": "#…",      // active tab text and hovered glyphs on it, `--background`
    "headerTextMutedFocused": "#…", // header buttons on the focused header
    "tabTextFocused": "#…",         // inactive tab text on the focused header
    "tabIdle": "#…",                // resting chip behind an inactive tab, `--hover`
    "tabActiveFocused": "#…", "tabIdleFocused": "#…", "tabHoverFocused": "#…", // tab chips on it
    "danger": "#…",                 // close button hover, `--destructive`
    "paneSheen": "#…",              // top stop of the pane fill's vertical gradient (bottom = `pane`)
    "headerDimOpacity": 0.62,       // header opacity of unfocused panes while some pane is focused
    "terminal": {                   // passed to each Ghostty terminal
      "fontSize": 13, "background": "#…", "foreground": "#…", "cursor": "#…",
      "palette": ["#…", /* 16 */]
    }
  }
}
```

Geometry rule (must match the web CSS exactly, see `.leaf-frame` in
`frontend/src/styles.css`): a pane's frame is its layout rect mapped onto
`bounds`, inset by `gap / 2` on every side. The maximized pane fills `bounds`
exactly, with no inset, border or radius; every other pane is hidden while one
is maximized. The body is the frame inset by 1 px left, right and bottom and
`headerHeight` on top.

How the native grid reads the theme (native-grid):

- Every key added by grid-bridge above is optional. Missing ones fall back:
  `header` → `pane`; `headerBorder` → `border`; `headerFocused` →
  `headerText`; `headerTextFocused` → `canvas`; `headerTextMutedFocused` and
  `tabTextFocused` → oklab mixes of `headerTextFocused` into `headerFocused`
  (58 % and 72 %, as the CSS does); `tabIdle` → `tabHover`;
  `tab{Active,Idle,Hover}Focused` → `headerTextFocused` at 20 / 8 / 14 %
  alpha; `danger` → the dark theme's destructive red (phase 2: `stateErrored`
  is neither sent nor read, Contract 9);
  `headerDimOpacity` → 0.62. `paneSheen` is accepted and unused (the web's
  chrome and surface frames paint no fill; the body is flat `pane`).
- `pane` is the body fill behind a native terminal, `borderFocused` the inner
  1 px ring of the focused pane, `tabHover` the hovered inactive tab, `accent`
  the divider hover filament, `stateWaiting` / `stateCompleted` the tab tints
  and the waiting / unread rings. `chromeFontSize` is the tab label size (web: 10).
- The grid does not paint `canvas`; the web canvas shows through the gutters.
- Color strings may also be `#rgb[a]`, `#rrggbbaa`, `rgb[a]()`,
  `color(srgb …)`, `oklch()`, `oklab()` or `transparent`; an unparsable color
  falls back like a missing one.
- A tab's `unread` is true while its completed or errored turn is
  unacknowledged (green tab tint, pane ring, hidden-completion dot).
- A tab whose `state` is `waiting` tints its chip and pulses its logo; its
  pane wears the unread ring's look in `stateWaiting` while the pane is not
  focused (any tab of the pane, not only the active one; never a spotlight
  pane). Waiting outranks the unread ring; focus outranks waiting.
- Snapshots apply in arrival order. (The `generation` counter this contract
  first had was never read and was removed in phase 2, Contract 9.)

Clarifications (grid-bridge):

- `bounds` is the grid root's padding box (`[data-dnd-root]` minus its
  `gap / 2` border), so the outer gutter is `gap` like between panes.
- `headerHeight` is the distance from the frame's top edge to the body's top
  edge (the frame's 1 px border plus the web header's height).
- The frontend sends every color as opaque `#rrggbb`, translucent web tokens
  already composited over what they sit on (e.g. `tabActive` = `--selected`
  over `header`, `borderFocused` = the 26 % ring over `border`).
- Divider `id` is an opaque string. Divider `rect` is the 6 px web hit area
  converted to layout units for the current `bounds`. The grid's own resize
  handles are wider: the whole gutter between two panes plus 2 pt into each
  (never the gutter around the grid, which is the web's), and where splits of
  both orientations meet one handle that moves all of them, in any direction
  (one `divider-move` per split, so the web keeps one pending move per
  divider per frame). The grid sets the resize cursor from its own pointer
  tracking and sets the arrow again when the pointer leaves a handle: nothing
  under it would.
- Panes that are hidden but alive (other project, minimized, parked) are in the
  snapshot with `visible: false`, so their terminals keep their state. In the
  cross-project view the visible panes are the spotlighted sessions at their
  spotlight rects. Each matching session appears in a one-tab pane. Layout
  sessions use `spotlight:<sessionId>` and carry their original `cellId` for
  event routing. Sessions without a layout pane use `orphan:<sessionId>`.

## Contract 2: C ABI (Rust → Swift), added to `libRaumTerm.dylib`

```c
// Create the grid for `window` (an NSWindow*). One grid per window.
void raum_grid_create(void *window, RaumGridEventCallback event);
// Replace the grid's state. `json` is contract 1, NUL-terminated UTF-8.
void raum_grid_apply(const char *json);
// Output bytes for a native-body session. Any thread.
void raum_grid_feed(const char *session_id, const uint8_t *bytes, intptr_t len);
// Web overlays over the whole grid (same meaning as today's per-pane call),
// in CSS pixels from the top-left of `bounds`. Each hole is nine doubles:
// x, y, width, height, its top-left, top-right, bottom-right and bottom-left
// corner radii (a rounded menu or toast is cut out rounded), and the
// overlay's id, stable across calls: an id that comes or goes is an overlay
// opening or closing, and the terminals fade out of its place or back in on
// contract 6's `motion.overlay`. Each veil is nine: x, y, width, height, r,
// g, b, a (0–1), and fades (1: the web fades it in and out, and its tint
// fades on `motion.overlay` too; 0: it comes and goes at once).
void raum_grid_set_overlays(const double *holes, intptr_t hole_count,
                            const double *veils, intptr_t veil_count);
void raum_grid_destroy(void);

// (json) — contract 3. Valid only during the call. Main thread.
typedef void (*RaumGridEventCallback)(const char *json);
```

Terminal input and size keep their existing shape but are keyed by session:
`{"type":"input","sessionId":…,"base64":…}` and
`{"type":"resize","sessionId":…,"cols":…,"rows":…}` arrive as grid events.

`raum_grid_feed` for a session no snapshot has named yet is kept (up to
1 MiB, Ghostty's pre-surface buffer) and shown once a snapshot names it, so
output can be routed before that snapshot lands.

The existing per-pane `raum_term_*` functions stay until wave 2 removes their
last caller; the grid reuses their internals (terminal hosting, cut-outs,
appearance).

## Contract 3: grid events (Swift → Rust → web)

JSON objects with a `type`. Rust adds nothing; it forwards to the frontend as
`native-grid:event`, except `input` and `resize`, which it handles itself.

| `type` | Fields | Web does |
| --- | --- | --- |
| `focus` | `pane`, `tab` | focus that pane (same path as clicking it) |
| `tab-select` | `pane`, `tab` | `setActiveTabId` |
| `tab-close` | `pane`, `tab` | close that tab's session and remove it |
| `tab-new` | `pane` | add a tab (same as the header's `+`) |
| `pane-minimize` | `pane` | `minimizePane` |
| `pane-maximize-toggle` | `pane` | `toggleMaximize` |
| `pane-close` | `pane` | close every tab, remove the pane |
| `divider-move` | `path`, `index`, `position` (new boundary position, layout units of the whole grid, along the axis it moves on) | `setSplitRatiosByBoundary` |
| `divider-reset` | `path`, `index` | equalize that node |
| `key` | `key`, `code`, `meta`, `shift`, `alt`, `ctrl` | replay into the keymap (exists) |
| `context-menu` | `pane`, `tab`, `x`, `y` (window CSS px, from the content's top-left) | open the web pane menu there |
| `input` | `sessionId`, `base64` | (Rust) write to the session's bridge |
| `resize` | `sessionId`, `cols`, `rows` | (Rust) resize the tmux window |

## Behaviour the native grid must have

- **Animation.** When a snapshot carries `animate`, every pane frame moves from
  its current rect to the new one in one `NSAnimationContext` group with that
  duration and cubic-bezier. Header, tabs, border and terminal move together.
  Panes that appear fade in; panes that disappear fade out. With `animate`
  null, changes apply immediately.
- **Terminal refit once per animation.** Grow: fit to the final size before
  animating, so the frame reveals laid-out content. Shrink: crop while
  animating, fit on landing. (`place` and `raum_term_animate_frame` already
  implement this for a single pane.)
- **Hidden panes keep their terminal state.** `visible: false` hides the views;
  it does not destroy them. A pane leaves the grid only when it leaves the
  snapshot.
- **Focus.** Clicking anywhere in a pane emits `focus`. A native-body pane that
  is `focused` gets first responder. The focused pane uses `borderFocused`.
  When `focused` is null or names a pane whose active tab is a web body, the
  grid gives first responder back to the webview (added by grid-bridge).
- **Header.** Left: tab strip (kind glyph, state dot, label, close on hover).
  Then `+`. Right: minimize, maximize/restore, close. Double-click on the
  header or a native body emits `pane-maximize-toggle`.
- **Web bodies.** For `nativeBody: false` the grid draws frame and header only;
  the body area is transparent and does not take clicks, so the web terminal
  underneath shows and works.
- **Cut-outs and veils** apply to the whole grid, so a web menu, dialog or
  tooltip over any part of it — header included — shows through. They can
  also cover canvas outside any pane (the empty-state screen when the layout
  has no panes is web and arrives as cut-outs).
- **The webview never comes back black** (`WebCover.swift`). WebKit stops
  drawing a page whose window is out of sight, and after long enough the
  system reclaims its tiles: a window that returns would show them black
  around the grid until the page process wakes. So when the window's
  occlusion state loses `visible`, WebKit paints a snapshot of the page and
  it is laid over the webview, under the grid; on the return it stays until
  the page has drawn a frame (two `requestAnimationFrame`s in the client
  world, at most 3 s), then fades out in 120 ms. It never takes the pointer,
  and a window resized under it drops it.
- **Look.** It must be indistinguishable from the web chrome it replaces. Take
  sizes, spacing, radii and states from `frontend/src/styles.css`
  (`.leaf-frame`, `.pane-header`, tab rules) and
  `frontend/src/components/terminal-grid/{leaf-frame,pane-header,tab-item,glyphs}.tsx`.
  Colors come from the snapshot's `theme`, never hard-coded.

## Assignments

Three agents work in parallel in this worktree. Each owns the files listed and
edits nothing else. Nobody commits; nobody runs the app, `task dev`, or
anything that captures the screen.

### A — Rust layout model (`layout-core`)

Owns: `crates/raum-core/src/layout/**`, and the one `pub mod layout;` line in
`crates/raum-core/src/lib.rs`.

Port `frontend/src/lib/layoutTree.ts` to Rust: the tree types, every pure
operation, and projection to rectangles in layout units (`LAYOUT_UNIT = 10000`).
Port its tests (`layoutTree.test.ts`) one for one, and add the pure layout
operations that live in `runtimeLayoutStore.ts` (split, remove, swap, move to
edge, set ratios by boundary, equalize, tile, compact) with the cases from
`runtimeLayoutStore.test.ts` that cover them. Types derive `Serialize` /
`Deserialize` with the field names the persisted layout TOML already uses.
No Tauri, no I/O.

Done when: `cargo test -p raum-core layout` passes and
`cargo clippy -p raum-core --all-targets -- -D warnings` is clean.

### B — Native grid view (`native-grid`)

Owns: `native/RaumTerm/**`.

Implement contracts 1–3 in Swift: snapshot decoding, the grid view and its
pane, header, tab and divider views, animation, event emission, grid-wide
cut-outs. Split `RaumTerm.swift` into focused files as needed; keep the
existing `raum_term_*` functions working. Add a `RaumTermTests` target that
tests snapshot decoding and the geometry rule (layout units → points,
maximized, gap) without creating a window.

Done when: `swift build -c release --package-path native/RaumTerm` and
`swift test --package-path native/RaumTerm` pass.

### C — Bridge and web integration (`grid-bridge`)

Owns: `src-tauri/src/native_term.rs`, the command list in
`src-tauri/src/lib.rs`, `frontend/src/lib/nativeGrid.ts` (new) and its test,
`frontend/src/lib/nativeTerminalSpike.ts`,
`frontend/src/components/terminal-grid/{index,surfaces,leaf-frame}.tsx`,
`frontend/src/styles.css`.

Rust: load the `raum_grid_*` symbols (optional — an older library without them
must still load), add commands `native_grid_apply` and
`native_grid_set_overlays`, route bridge output to `raum_grid_feed` by session
id, handle `input` and `resize` events, forward the rest as `native-grid:event`.

Web: build the snapshot from the layout store, the surface projection, the
divider geometry, agent state and theme tokens (read the CSS variables at
runtime); publish it on change, coalesced to one per frame, with `animate` set
when the change is a layout transition and null during a divider drag or window
resize. Handle `native-grid:event` by calling the store functions in contract
3. While the native grid is active, hide the web chrome layer and web dividers
(keep them in the DOM, so turning the grid off restores them). Move the overlay
scanner to scan the grid bounds once instead of per pane. Remove the per-pane
attach, frame-following and transition hand-off that the grid replaces.

Done when: `bunx tsc --noEmit`, `bunx vitest run` and `bunx oxlint` pass in
`frontend/`, and `cargo clippy -p raum --all-targets -- -D warnings` and
`cargo test -p raum --lib` pass.

### Shared rules

- **Disk is nearly full.** Rust commands must use
  `CARGO_TARGET_DIR=/Users/andremonaco/Projekte/private/raum/target/perf-worktree`
  (already populated). Never create another target directory. Never run
  `cargo build --release` or `cargo tauri build`.
- Cargo serializes on that directory's lock, so builds queue; that is expected.
- B and C meet only at the contracts above. If a contract turns out to be
  wrong or incomplete, change it here in this file and say so in the final
  report, rather than working around it silently.
- Report at the end: what was built, what was verified by which command, what
  was not verified, and every deviation from this plan.

## After the parallel work: integration (one agent)

Runs every check from all three assignments together, fixes mismatches between
B and C at the contracts, and reviews the diff for the shared rules. Does not
add features.

## What only a person can verify

No agent can see the app. After integration these need a human in the dev app:
look and feel against the web chrome, the maximize and restore animation,
divider dragging, focus and typing, and web overlays over the header area.

## Wave 2 (in progress): interactions the native header lost

Wave 1 is built, integrated and confirmed in the app: maximize and restore
move frame, header and terminal as one. What the native grid does not do yet
is everything the hidden web header used to do with the pointer. Wave 2 puts
that back, natively, and makes parking release native terminals.

### Contract 4: additions for wave 2

Snapshot (contract 1), all optional and additive:

- Tab: `"tooltip": "…"` — text for the tab's native tooltip.
- Tab: `"renamable": true` — double-click on the label edits it in place.
- Pane: `"draggable": true` — the header's empty area and its tabs start drags.
- Top level: `"dropTargets": true` — panes accept pane and tab drops.

New events (contract 3). The web side maps each to the store function named;
those are the same functions the web drag-and-drop uses today
(`frontend/src/lib/paneDnD.ts`, `frontend/src/components/terminal-grid/index.tsx`).

| `type` | Fields | Web does |
| --- | --- | --- |
| `pane-drop` | `source` (pane), `target` (pane or null), `zone` (`left`/`right`/`top`/`bottom`/`center`) | `target` set and `center`: start a cross-harness review (`startReviewFromDrop`), as the web does — not `swapPanes`, see below; `target` set and an edge: `movePaneToEdge`; `target` null: `movePaneToRootEdge` |
| `tab-move` | `tab`, `fromPane`, `toPane`, `toIndex` | same pane: `moveCellTab`; another pane: move the tab into that pane at `toIndex` |
| `tab-detach` | `tab`, `fromPane`, `target` (pane or null), `zone` | `detachCellTab`, then place the new pane like a `pane-drop` |
| `tab-rename` | `pane`, `tab`, `label` (empty = clear) | `setTabLabel` |

Clarifications (grid-bridge-2):

- A `center` drop on another pane does what the web's does today: if both
  panes are agents it starts a cross-harness review of the target (a picker
  opens; the dragged pane stays where it was), otherwise nothing happens. No
  gesture swaps panes any more. `target: null` with `center` does nothing.
- Every `pane-drop`, `tab-move` and `tab-detach` is answered by a snapshot
  with `animate` set, also when nothing changed (a review, a refused move), so
  the dragged view always settles. `tab-rename` is answered by a snapshot too
  (`animate` per the usual rule).
- `toIndex` is the tab's index in the destination strip after the move
  (clamped). Into another pane: the web has no such gesture and the store no
  such operation; the web side moves the same tab (same `id`) into the pane,
  makes it that pane's active tab, focuses that pane, and closes the source
  pane if it was its last tab. It refuses (and the answering snapshot puts
  the tab back) when the two panes' kinds differ or the tab has no
  `sessionId` yet.
- `tab-detach` of a pane's only tab is a `pane-drop` of that pane.
- `tooltip` is the web tooltip's text: the label in upper case, then the last
  prompt's preview on the following lines. Absent when both are empty.
- `renamable` and `draggable` are false, and `dropTargets` is false, in the
  cross-project spotlight (the web's spotlight frames do neither); spotlight
  orphans are never renamable.
- `highlight` is present only on a visible pane. `file-drop` (a file drag
  over the pane's active tab; never on shell panes) wins over `review-link`
  (the active tab's session is in a review; project view only).

Native drag behaviour:

- A pane drag starts from the header's empty area after a 4 px threshold. The
  dragged pane lifts (slight scale, deeper shadow) and follows the pointer;
  its terminal moves with it. The other panes stay put.
- While dragging, the pane under the pointer shows one of five drop zones:
  the outer 25 % on each side is that edge, the middle is `center`. Within
  24 px of the grid's own edge the zone is a root edge (`target: null`). Draw
  the zone as a tinted overlay using `accent`, matching the web guides
  (`.drop-zone-guide` rules in `frontend/src/styles.css`).
- A tab drag reorders within its strip with the neighbours sliding aside;
  dragged over another pane's header it inserts there; dragged over a pane
  body it becomes a detach with the same five zones.
- Escape or releasing outside any zone cancels and animates everything back.
- On drop, emit the event and keep the dragged view where it is; the next
  snapshot (with `animate`) settles every pane into place.

Clarifications (native-interactions), additive:

- Theme (optional): `"projectAccent": "#…"` — `--project-accent`, the
  file-drop target's ring and glow. Falls back to `headerText`, as the CSS
  falls back to `--foreground`.
- `tab-move` `toIndex`: within the same pane it is the tab's final index
  (`moveCellTab` semantics); into another pane it is the insertion index in
  that pane's tabs, `0…count` (`count` appends).
- `pane-drop` never has `target == source`; `tab-detach` never has
  `target == fromPane` with zone `center` (an edge of its own pane is valid:
  split it). `target: null` zones are never `center`.
- Following grid-bridge-2's rules above, the grid offers `center` only when
  both panes are agents (kind not `shell`/`empty`), and offers another pane's
  strip to a tab only when that pane has the same `kind` and the tab has a
  `sessionId`; elsewhere a header counts as the top of its pane's body.
- Drops are offered only while `dropTargets` is true and no pane is
  maximized. A maximized pane does not start a pane drag (its tabs still
  reorder). A tab of a one-tab pane drags the whole pane, as on the web.
- After a drop the grid waits for the snapshot that answers it; if none
  arrives within 600 ms it animates the drop back. So a drop the web rejects
  needs no reply, and an accepted one should publish with `animate`.
- `tab-rename` `label` is trimmed; whitespace only sends `""`.
- `tooltip` is plain text; newlines are kept.
- The grid drops late output for a session whose terminal it tore down
  (and frees the buffer), until a snapshot names the session as a native
  body again (`raum_grid_apply` re-admits it before hopping to the main
  thread). Rust stopping the routing is therefore an optimization, not
  needed for correctness.

Parking: a pane hidden for 30 s is parked on the web side. Its tabs are then
sent with `nativeBody: false`, so the grid destroys their terminals and Rust
stops routing their output. When shown again they return as `nativeBody: true`;
the terminal is recreated and the first-size nudge repaints it. (grid-bridge-2:
the web terminal under the pane remounts — and reattaches with a new bridge —
only once that snapshot has routed the session, so the new bridge's in-band
repaint of the screen lands in the new native terminal; the grid must report
the recreated terminal's size with a `resize` event like a new one.)

Also in this wave: the unread ring's outer glow, and the review-link and
file-drop highlight states (new optional pane field `"highlight"`:
`"file-drop"` or `"review-link"`).

### Wave 2 assignments

Two agents, same shared rules as wave 1.

**D — Native interactions (`native-interactions`).** Owns `native/RaumTerm/**`.
Implements everything under "Native drag behaviour", tab rename, tooltips, the
glow and highlight states, and terminal teardown when a tab stops being a
native body. Adds unit tests for the pure parts (zone hit-testing, tab
insertion index). Done when the package builds in release and `swift test`
passes.

**E — Web side of wave 2 (`grid-bridge-2`).** Owns `frontend/src/lib/nativeGrid.ts`
and its test, `frontend/src/components/terminal-grid/surfaces.tsx`,
`src-tauri/src/native_term.rs`, and the command list in `src-tauri/src/lib.rs`.
Sends the new snapshot fields, handles the four new events, marks parked tabs
`nativeBody: false`, and removes the per-pane `native_term_*` commands and
frontend leftovers that nothing calls any more (the Swift `raum_term_*`
functions stay). Done when the frontend and Rust checks from assignment C pass.

## Wave 3 (in progress): drag that previews its landing, and review by button

Waves 1 and 2 are built, integrated and confirmed in the app. Two things came
back from using it:

1. **Dragging must feel like it did in the web grid.** There, the layout
   previews the drop while you are still holding the pane: the siblings reflow
   to where they will end up, and the dragged pane snaps into its landing slot
   at its final size, so what you see before releasing is what you get. The
   native drag only tints a zone.
2. **Drop-on-center to start a review is going away.** It was easy to trigger
   by accident. A review is started from a button in the pane header instead.

### Contract 5: additions for wave 3

Events (contract 3):

| `type` | Fields | Web does |
| --- | --- | --- |
| `drag-hover` | `kind` (`pane` or `tab`), `source` (pane), `tab` (when `kind` is `tab`), `target` (pane or null), `zone` (`left`/`right`/`top`/`bottom`, or null for "no landing") | sets the same drag-preview state the web drag uses, so the layout projection yields the preview tree; publishes a snapshot with `animate` and `drag` set. `zone: null` restores the real layout. |
| `drag-end` | `committed` (bool) | clears the drag-preview state. On `committed: true` the `pane-drop` / `tab-detach` that follows applies the change. |
| `pane-review` | `pane`, `tab` | starts a review of that tab's session (see below) |
| `pane-reference` | `pane`, `tab` | copies that tab's session reference (`session_reference_copy`; the backend writes the clipboard, as no webview click started it) |

`pane-drop` and `tab-detach` no longer carry `zone: "center"`.

Snapshot (contract 1), optional and additive:

- Top level: `"drag": { "source": "<pane id>" }` — a drag preview is showing.
  Every pane's `rect` is then its place in the *previewed* layout, including
  the source pane's own landing rect.
- Pane: `"reviewable": true` — show the review button in this pane's header,
  and the link button (copy session reference) right before it.

Clarifications (grid-bridge-3), additive:

- `drag` is present only while a preview shows. It is absent from the answer
  to `zone: null`, to `drag-end` and to a drop, and from the answer to a hover
  the web cannot preview (a target outside the shown layout, the pane itself).
  Those answers carry the real rects.
- A tab detach preview (`kind: "tab"`, a pane with two or more tabs) has the
  shape native-drag describes below: the tab stays in its pane, `drag.source`
  is that pane, and the web always sends `drag.landing`, the rect the new pane
  takes in the previewed layout. The `tab-detach` that ends the drag builds
  exactly that layout (the tab leaves its pane and a new pane splits off at
  `target`/`zone`), so the new pane appears at `landing`. `kind: "tab"` for a
  one-tab pane previews a drag of that pane (`drag.source` is the pane, no
  `landing`).
- A committed `drag-end` and the drop that follows it share one answer. The
  preview stays until the drop applies, in the same update, so that answer
  goes straight from the preview to the result: same rects, `animate` set, no
  `drag`. If no drop arrives within 300 ms, the answer is the real layout.
- `SNAP_HYST_PX` and `.is-snapped`, named under "Native drag behaviour"
  below, belonged to the removed review snap and no longer exist. The zone
  hysteresis is `paneZone`'s enter and exit bands and `rootEdgeZone`'s
  margins in `paneDnD.ts`.
- The web clears a preview that has had no `drag-hover` for 5 s, and on any
  pointer press in the webview (which the native drag rules out while the
  button is held). A `drag-hover` repeating the landing already shown (the
  keep-alive below) only restarts that timer: nothing is recomputed and no
  snapshot is published for it.
- A tab detach (previewed or not) records no undo history, like the web
  header's detach. A pane drop still does.
- `reviewable` is sent only on project-view layout panes of an agent kind
  whose active tab has a `sessionId`. `pane-review` opens the picker for the
  session of `tab` (the active tab when `tab` is absent), making `tab` active.
  The picker chooses the reviewer's harness (it defaults to one other than the
  reviewed pane's) and model.
- `pane-drop` and `tab-detach` with `zone: "center"` (from an older grid)
  change nothing; they are still answered.
- While the web review picker is open, `focused` is null, so the grid's
  existing on-change rule hands the keyboard to the webview (and the pane is
  drawn unfocused). Closing the picker publishes the real `focused` again,
  which gives the terminal the keyboard back. No native change is needed.
- Review button glyph, as the web header draws it (`pane-header.tsx`): an eye
  in a 12 × 12 box, no fill, stroke 1.6, round caps and joins: path
  `M1 6C2.4 3.6 4 2.5 6 2.5S9.6 3.6 11 6C9.6 8.4 8 9.5 6 9.5S2.4 8.4 1 6Z` and
  a circle of radius 1.5 at (6, 6). Tooltip: "Review this session".

Clarifications (native-drag), additive:

- A `kind: "tab"` preview is the layout as if the tab were already a pane of
  its own at `target`/`zone`. The tab stays listed in its pane until the drop
  (the preview changes rects, not tabs), and the new pane is not in `panes`.
  Instead `drag` may carry `"landing": { x, y, w, h }` (layout units): the
  rect that new pane would take; the grid draws the landing there. Without
  it the grid derives it (half of the target's rect on that side; for a grid
  edge, the share `splitAtRoot` gives a new root child). A `kind: "pane"`
  preview needs no `landing`: the source pane's own `rect` is it.
- Order: `drag-hover` (zone) … `drag-hover` (`zone: null`) … `drag-end`, then
  the drop event when committed. `drag-end` is sent once per pane drag, and
  once per tab drag that sent any `drag-hover` (a tab drag that ends in a
  strip then sends its `tab-move` after it). A `drag-hover` with a zone is
  answered by a snapshot with `drag`; `zone: null` and `drag-end` by one
  without. If none answers within 600 ms the grid restores the real layout
  itself and does not snap.
- A preview snapshot that arrives after a committed release is taken as the
  final layout; after a cancelled one its rects are ignored until a snapshot
  without `drag` arrives.
- `pane-review` `tab` is the pane's active tab (null when it has none); so is
  `pane-reference`'s.
- Link button glyph: a chain link in the same 12 × 12 box, stroke 1.6, round
  caps and joins: `M4.5 8.5H3.5A2.5 2.5 0 0 1 3.5 3.5H4.5`, its mirror
  `M7.5 3.5H8.5A2.5 2.5 0 0 1 8.5 8.5H7.5` and `M4 6H8`. Hovering it
  shows "Copy session reference" in the grid's own tip after the readouts'
  0.3 s delay (no system tooltip); a press puts that tip away.
- A copy confirms on the button, not with a toast: once the backend has
  written the clipboard the web calls `raum_grid_perform(sessionId,
  "reference-copied")` (from the button and from the web menus alike), and
  a tip flashes under the link button of a pane whose active tab shows
  that session for 1.5 s: the grid's own tooltip chip (as the usage
  indicators'), a copied-clipboard glyph 11 px before the text "Session
  link": a board `M7.8 2.6H8.8…9.8 3.6V10.2…8.8 11.2H3.2…2.2 10.2V3.6…3.2
  2.6H4.2` (r1 corners, open at the top), a check `M4.3 7.2L5.6 8.5L7.8 6.1`
  (same stroke) and a filled clip `4.2,0.8 3.6×2.8` r0.8 standing above the
  board. A stroked clip ran into the board's top and read as a notepad. The button itself does not change.
  VoiceOver hears "Session link copied". Another copy meanwhile starts the
  time over; the button hiding or another tab becoming active ends it at
  once. A hidden button shows nothing.
- Keep-alive: while a landing stays engaged (the user holds the pane still on
  it), the grid sends the identical `drag-hover` again every 2 s, so the
  web's 5 s idle clear never drops a preview that is still held. The web
  should restart that timer on every `drag-hover`; a repeat changes nothing,
  and answering it is optional. The review glyph is grid-bridge-3's eye above.
- Drag look, as the web drag had it: the dragged pane is a mock card (its
  frame and header, `.pane-drag-body` for its body; the native terminal is
  covered and keeps its size until the drop settles), and while a pane is
  dragged, or a tab is off the strips, every other pane shrinks to
  `--dnd-pane-shrink` (0.965, 220 ms `--motion-ease`); the snapped card
  wears the same shrink. New event, so the web's surfaces under web bodies
  (shell panes, which the grid draws see-through) shrink with their frames:

  | `type` | Fields | Web does |
  | --- | --- | --- |
  | `drag-active` | `active` (bool), `kind` (`pane`/`tab`), `source` (pane), `tab` (when `kind` is `tab`) | `true`: the `.dnd-active` surface shrink (`.terminal-surface-frame` → `scale(var(--dnd-pane-shrink))`, 220 ms) on every surface, except `source`'s for `kind: "pane"` (the grid covers that one). `false`: undo it. |

  `true` is sent at the pick-up of a pane (and when a tab leaves the strips),
  `false` when the look ends (back on a strip, release, Escape), before any
  `drag-end` or drop of that drag. They always alternate; no snapshot needs
  to answer them.

Native drag behaviour, replacing the zone tint of wave 2. Match the web
exactly; the reference is `frontend/src/lib/paneDnD.ts` (snap hysteresis
`SNAP_HYST_PX`, edge dwell `EDGE_PREVIEW_DWELL_MS`, zone rules in `paneZone`)
and the `.surface-dragging-source`, `.is-snapped`, `.is-edge-snapped` and
landing rules in `frontend/src/styles.css`:

- The dragged pane lifts and follows the pointer as before.
- When the pointer settles on a zone (same dwell and hysteresis as the web),
  emit `drag-hover`. The answering snapshot carries `drag`; animate every
  *other* pane to its previewed rect, and snap the dragged pane into its own
  landing rect at final size while the button is still down. Its terminal is
  refitted to that size on snap, so the content already reads as it will.
- Moving off the zone un-snaps: the pane returns to following the pointer and
  `drag-hover` with `zone: null` restores the layout.
- Release while snapped: emit `drag-end` (`committed: true`) and the drop
  event. Nothing should visibly move, because everything is already in place.
- Release while not snapped, or Escape: `drag-end` (`committed: false`), and
  everything animates back.
- Tab detach previews the same way. Tab reorder and cross-pane tab moves keep
  their wave 2 behaviour.
- There is no `center` zone any more.

Review by button:

- Each reviewable pane's header gets a review button at the right, before
  minimize. Reviewable means: an agent pane whose active tab has a live
  session, outside the cross-project view.
- `pane-review` opens the existing review picker for that session and, on
  confirm, spawns the reviewer next to it with `spawnReviewerPane`, linked to
  the reviewed session exactly as a drop-started review was. No source pane is
  involved any more: the reviewer is always a new session.
- Drop-to-review is removed everywhere: the native center zone, and the web
  grid's drop handlers, guides and tests. The web header gets the same button,
  so the plain-web fallback keeps the feature.

### Wave 3 assignments

Two agents, same shared rules as before.

**F — Native drag preview and review button (`native-drag`).** Owns
`native/RaumTerm/**`. Done when the package builds in release and `swift test`
passes, with unit tests for the dwell/hysteresis state machine and the new
snapshot fields.

**G — Web side of wave 3 (`grid-bridge-3`).** Owns `frontend/src/lib/nativeGrid.ts`
and its test, `frontend/src/lib/paneDnD.ts` and its test,
`frontend/src/lib/dropZones.ts` and its test,
`frontend/src/components/terminal-grid/{index,pane-header,tab-item,review-spawn,review-picker-store,review-picker-overlay,drop-zone-guides}.{ts,tsx}`,
`frontend/src/components/terminal-grid.surface.test.tsx`, `frontend/src/styles.css`.
Done when the frontend checks from assignment C pass.

## Wave 4 (in progress): the new design, and drag polish

Waves 1–3 are built, integrated, confirmed in the app, and committed. `dev`
has since been merged into this branch (merge commit `c719c81`); it changed
the pane design and added layout motion. Two things follow.

### 1. Carry `dev`'s design into the native grid

The native chrome was ported from the CSS as it was at `0dd6eba`. `dev`
rewrote much of it ("overlay pane design", layout motion, `paneMotion.ts`).
The native grid must now look and move like the web chrome on this branch's
current `HEAD`, not like the old one. The exact changes are in:

```
git diff 0dd6eba dev -- frontend/src/styles.css \
  frontend/src/components/terminal-grid frontend/src/lib/paneMotion.ts \
  frontend/src/components/divider-layer.tsx
```

Rule from the user: a change `dev` made to code this branch replaced is not
dropped; it is carried over to the native way of doing the same thing.
Known cases:

- Pane frame, header, tab and divider look and metrics (the overlay pane
  design).
- Layout motion: the durations and easing of `.surface-motion` / `.leaf-frame`
  and the pane-enter motion driven by `enteringPaneIds` (`paneMotion.ts`).
- Links: `dev` made OSC 8 hyperlinks and URLs in the web terminal open in the
  system browser. Native Ghostty terminals must do the same on Cmd+click.

### 2. Drag polish (from using wave 3)

- The harness logo on the drag card is clipped (seen with Codex). It must be
  fully visible at every card size.
- No grip pills (the "…" pills) while dragging. The dragged card simply floats.
- Pane movement feels hectic at times. It must feel calm and deliberate:
  one continuous motion per pane that retargets smoothly when the destination
  changes instead of restarting, no pop in scale at the moment of snapping,
  and previews that do not flap when the pointer sits near a zone boundary.
  Use `dev`'s layout-motion curve and durations as the reference for what
  "right" feels like, since that motion was designed for this app.
- Blue (accent) marks show at panes' rounded corners. Nothing accent-coloured
  may appear at a pane's corners at rest; find the ring or stroke whose radius
  or inset does not match the pane's clip and fix it.

Clarifications (native-redesign), additive — what the drag polish found:

- Codex logo cut on the drag card: CoreSVG (the SVG reader behind
  `NSImage`) rejects an arc whose flags run into the next number (`0 012.285`,
  which browsers accept) and drops the rest of the path. The logo's path data
  now spells every number out; the logo is aspect-fit in a box that shrinks
  with a small card, never stretched or overflowing its body.
- Hectic movement: every retarget restarted the pane's animation from where
  it was drawn on a fresh fast-leaving curve, so each new snapshot or pointer
  move during a glide made the pane lurch; the glide back to the pointer was
  re-aimed with an ever shorter duration; the snap popped its scale from 95 %;
  scale, frame, rings and shadows ran on different durations (160, 200, 220
  ms), and the shadows blinked out during every resize; previews flipped as
  soon as the pointer left a zone. Now: additive retargeting motion on dev's
  curve and durations, one owner per property (`move` for frames,
  `raum.transform` for the scale, `fade` for opacities), the snap's scale on
  the frame's own motion, shadows following the frame, and `DragHover`'s
  minimum hold and leave grace.
- Accent marks at the corners (not reproducible without the app, so these
  are the causes found, all removed): no native ring was off-centre (every
  ring is concentric with the frame by exactly its inset, now tested), but
  the lifted card's accent rings and glow stayed in the tree after every
  drag, unhidden at opacity 0, with three owners of that opacity (a fade,
  the frame-animation canceller, a shadow re-reveal timer that fired after
  resizes) — any of them losing a race left accent at the pane's edge; a
  divider hidden or stepped aside under the pointer never heard it leave
  and came back lit in the accent; and the hidden web chrome frames still
  painted edges and shadows in states whose selectors outrank
  `[data-native-grid]`, right under the native corners. Now the edge wears
  one look at a time, the look not shown is hidden once its cross-fade
  ends, a divider forgets its hover when hidden or dimmed, and grid-bridge-4
  forces the web frames' edges off.

### Contract 6: additions for wave 4

Decided by the two agents as they go and recorded here (snapshot fields for
the new design's tokens and metrics, a per-pane `entering` flag if the
pane-enter motion needs one, and anything else). Additive and optional, as
before.

Web side (grid-bridge-4). Every value is read from the live CSS at runtime
(`readGridTheme` / `readGridStyle` in `frontend/src/lib/nativeGrid.ts`): colors
from the custom properties, motion, shadows, dims and the body inset from the
web panes' own rules, resolved by the engine on a hidden copy of the structure
they match. `nativeGrid.test.ts` parses `styles.css` and fails when a rule or
token these reads depend on disappears or changes shape. Colors are opaque
`#rrggbb` as before.

dev's pane design in one paragraph (`styles.css`, "windows floating over the
app"): the whole shell is one colour, `--app-canvas`; the grid root paints
nothing. A pane is one flat sheet of `--terminal-bg` (header included, no line
under the header, no gradient) with a 1 px `--pane-border` edge and a soft
drop shadow. Focus is elevation, not colour: the focused pane's edge becomes
`--pane-border-focus` and its shadow `--pane-shadow-focus`, and while some
pane is focused every other pane's header *and body* recede to opacity 0.6.
There is no inverted header any more.

Existing theme keys whose values change (same keys, new meaning where noted):

| Key | Now | Note |
| --- | --- | --- |
| `canvas` | `--app-canvas` | Was `--selected` over `--background`; the grid root is transparent now. |
| `border` | `--pane-border` over `canvas` | The frame's 1 px edge (its fill is transparent, so the edge lies on the canvas). |
| `borderFocused` | `--pane-border-focus` over `canvas` | **Replaces** `border` on the focused pane. There is no inner ring any more. |
| `header` | `= pane` | The header paints `--terminal-bg`. |
| `headerBorder` | `= header` | No line under the header. |
| `headerFocused`, `headerTextFocused`, `headerTextMutedFocused`, `tabTextFocused`, `tab{Active,Idle,Hover}Focused` | equal to their unfocused keys (`header`, `headerText`, `headerTextMuted`, `headerTextMuted`, `tab{Active,Idle,Hover}`) | No focus inversion. |
| `paneSheen` | `= pane` | Flat fill. |
| `headerDimOpacity` | 0.6 (was 0.62) | Read from `[data-dnd-root]:has(.pane-selected) .leaf-frame:not(.pane-selected) .pane-drag-handle`. |
| `chromeFontSize` | 11 | Labels are no longer upper case; active tab weight 500, others 400. |
| `headerHeight` | 33 | Now frame top to the *web body's* top (`.terminal-surface-body` `top` + the frame's border), which is where a shell pane's web terminal starts under the see-through native body. Equal to border + header strip (1 + 32). |

New theme keys:

| Key | Type | CSS source | Fallback |
| --- | --- | --- | --- |
| `bodyDimOpacity` | number | `.terminal-surface-layer:has(.surface-focused) .terminal-surface-frame:not(.surface-focused) .terminal-surface-body` `opacity` | 0.6 |
| `headerControlsOpacity` | number | `.pane-header-controls` `opacity` (the `+` and the right-hand buttons); 1 while the pane is hovered or focused | 0.45 |
| `bodyInset` | number (px) | `.terminal-surface-body` `left` + the frame's `border-left-width`: the body's inset from the frame's left, right and bottom edges | 2 |
| `paneShadow` | string (CSS `box-shadow` list) | `--pane-shadow` (`.leaf-frame` `box-shadow`) | dark theme's |
| `paneShadowFocused` | string | `--pane-shadow-focus` (`.leaf-frame.pane-selected`) | dark theme's |
| `paneShadowLift` | string | `--pane-shadow-lift` (`.maximize-anim .terminal-chrome-frame.pane-max-anim-target`): the maximize / restore target while in flight | dark theme's |
| `paneEase` | string `cubic-bezier(…)` | `--pane-ease` (as `motion.move.easing`) | `cubic-bezier(0.32, 0.72, 0, 1)` |
| `paneMoveMs` | number | `--pane-move` (as `motion.move.durationMs`); 0 under reduced motion | 240 |
| `paneZoomMs` | number | `--pane-zoom` (as `motion.zoom.durationMs`); 0 under reduced motion | 320 |
| `headerReviewLink` | color | `color-mix(in oklab, var(--foreground) 3%, var(--terminal-bg))` (`.pane-review-linked .pane-drag-handle`) | |
| `headerReviewLinkHover` | color | same at 7%, while any linked pane is hovered | |
| `motion` | `GridMotion` | see below; `{}` under `prefers-reduced-motion` | `styles.css`'s values |

The shadows are sent as the CSS list the native theme parses (the Swift
side chose strings; adopted): outer layers only, in paint order, each
`<x>px <y>px <blur>px <spread>px rgba(r, g, b, a)` with the color resolved to
`rgba()`, `none` for no shadow, e.g.
`0px 1px 2px 0px rgba(0, 0, 0, 0.5), 0px 6px 14px -8px rgba(0, 0, 0, 0.6)`.
The light theme overrides all three shadows, hence read at runtime.
`paneEase` / `paneMoveMs` / `paneZoomMs` are the flat keys the native theme
reads (its names, adopted); `motion` carries the same two motions plus the
rest.

`GridMotion` (every entry optional; absent = that motion does not run, apply
the end state at once). `{ durationMs, easing }` is the `animate` shape;
`delayMs` appears only when non-zero:

| Key | Shape | CSS source | Values today |
| --- | --- | --- | --- |
| `move` | `{durationMs, easing}` | `.leaf-frame` `left` | 240, `--pane-ease` [0.32, 0.72, 0, 1] |
| `zoom` | same | `[data-dnd-root].maximize-anim .leaf-frame.pane-max-anim-target` `left` | 320, `--pane-ease` |
| `dragReflow` | same | `[data-dnd-root].dnd-active .leaf-frame` `left` | 200, `--pane-ease` |
| `dragShrink` | `+ scale` | same rule: `transform` timing and `scale(var(--dnd-pane-shrink))` | 240, `--pane-ease`, 0.965 |
| `enter` | `+ opacity, scale` | `.leaf-frame.pane-entering` `animation` and `@keyframes pane-enter`'s first frame | 280, `--pane-ease`, from opacity 0, scale 0.96 (about the pane's centre) |
| `maximizeSiblings` | `{scale, out: timing, in: timing}` | siblings of `.pane-maximized` (`opacity: 0; transform: scale(…)`, `opacity` transition = `out`, `transform` on `zoom`'s clock), and of the target during `.maximize-anim` (`in`) | 0.97; out 140 ease-out; in 220 ease-out after 100 |
| `border` | timing | `.leaf-frame` `border-color` (focus change) | 180 ease-out |
| `shadow` | timing | `.leaf-frame` `box-shadow` | 240 ease |
| `dim` | timing | the dimmed header's `opacity` (header and body dim) | 180 ease-out |
| `controls` | timing | `.pane-header-controls` `opacity` | 150 ease-out |

`animate` (contract 1) now carries `motion.dragReflow` while a native drag is
active (`drag-active` true) or a preview shows (`drag` present),
`motion.zoom` while a maximize / restore animates (the web's `.maximize-anim`,
380 ms from the toggle), and `motion.move` otherwise. It is still null for the
first snapshot, a divider drag, a window resize, a project or spotlight
switch, and when nothing moved — and also under reduced motion. One change:
a **worktree scope switch within a project now animates** (the web keeps the
frames and surfaces of the panes that stay mounted and lets them glide), so
`animate` is set for it; panes that only appear or disappear in that switch
pop in and out on the web.

New pane key: `"entering": true` while the pane plays its entrance
(`frontend/src/lib/paneMotion.ts` `enteringPaneIds`: a pane that just joined
the layout by a split, spawn, restore from the dock or undo, at most two per
change; never on boot hydration, a project switch or a scope switch). Present
for ~340 ms on a shown pane, absent otherwise and under reduced motion. Play
`motion.enter` on the whole pane (frame, header, body) about its centre,
whatever `animate` is; the neighbours move with `animate`. The web surface of
a shell pane plays the same entrance underneath.

Geometry change to contract 1's rule: the maximized pane is a card like every
other pane — its frame is `bounds` inset by `gap / 2`, with border, radius
and shadow (`.leaf-frame.pane-maximized { left: var(--inset) … }`) — not
full-bleed. `gap` is 10 now (read at runtime). The body is the frame inset by
`headerHeight` on top and `bodyInset` (2, not 1) on the other sides: on the
web the 1 px between the frame's border and the body shows the canvas.

How the web surfaces under see-through (shell) frames stay under them
(`[data-native-grid]` rules in `styles.css`): they move with dev's
`.surface-motion` timing (`--pane-move` / `--pane-ease`), the maximize target
with dev's `--pane-zoom` rule, maximize siblings fade and sink with dev's
rules, the drag shrink uses the `.dnd-active` transform timing and the drag
reflow its 200 ms, and a divider drag or window resize turns their
transitions off — each the same value `animate` / `motion` carries for that
change. The web frames' own edges, shadows, rings and outline are forced off
(`!important`) so nothing of the web chrome paints into the gutters.

Recommendations to the native side that follow from dev's web behaviour
(native-redesign decides): panes that appear without `entering`, or
disappear, do so at once (the web neither fades them in nor out); dim the
unfocused header and native body by painting `canvas` at `1 - opacity` over
them, which stays opaque and equals the web's opacity over the canvas; under
reduced motion (`motion` empty) siblings of the maximized pane just hide, with
no scale.

Terminal appearance (`theme.terminal`), from the web terminals' xterm theme
and options (`currentTerminalAppearance`; theme audit). Every color is opaque
`#rrggbb` in whatever CSS syntax the theme wrote it (`#rgb`, `#rgba`,
`#rrggbbaa`, `rgb()`, `hsl()`, named, …, resolved by the engine): the
background composited over `pane`, everything drawn on it over that
background, as xterm paints it. A key is absent when the theme does not set
it or sets no color.

| Key | Type | Source (xterm) |
| --- | --- | --- |
| `fontSize` | number | the app's terminal font size (existing) |
| `background`, `foreground`, `cursor` | color | `background`, `foreground`, `cursor` (existing; now any syntax) |
| `cursorText` | color | `cursorAccent`: the character under a block cursor |
| `selectionBackground` | color | `selectionBackground`, composited over `background` (translucent in 7 of the 15 catalog themes) |
| `selectionForeground` | color | `selectionForeground`, when the theme sets one |
| `palette` | array of 16, each color or `null` | the 16 ANSI colors **by index**: a slot that is unset or not a color is `null` and keeps the terminal's default; the others are sent. Absent when the theme sets none (was: all-or-nothing, dropped by one bad slot) |
| `boldIsBright` | bool | `drawBoldTextInBrightColors` (`BASE_TERMINAL_OPTIONS`, else xterm's default `true`) |
| `lineHeight` | number | `BASE_TERMINAL_OPTIONS.lineHeight` (1.1) |

Colors elsewhere are resolved the same way: web overlays' translucent fills
(veils) in `oklab()` / `lab()` keep their hue instead of turning black, and
`projectAccent` takes any project color syntax (an invalid one falls back to
`--foreground`, as the CSS does).

Clarifications (grid-bridge-4), answering native-side's points below:

- A `drag-hover` with a different landing while a preview shows (no
  `zone: null` in between) replaces the preview directly: one snapshot, from
  preview to preview, with `drag` set and `animate` = `motion.dragReflow`; the
  real layout is never published in between (tested).
- `tabActive` / `tabIdle` / `tabHover` are composited over `pane` (the
  sheet). `header`, `headerBorder`, `paneSheen` and the `*Focused` keys other
  than `borderFocused` are still sent (equal to their plain counterparts) for
  an older grid; the native grid no longer reads them.

Native side (native-redesign), additive:

- Reads every key above. Ignored now: `header`, `headerBorder`, every
  `*Focused` key but `borderFocused`, and `paneSheen` (one flat sheet, no
  inversion). `tabActive` / `tabIdle` / `tabHover` are chips on the sheet, so
  they should be composited over `pane`, not over `header`.
- Fallbacks for a missing (or unreadable) key, each `styles.css`'s dark
  value: `canvas` `color-mix(in oklab, #141418 68%, #000)`; `border` /
  `borderFocused` `headerText` at 11 % / 24 % over `canvas`; the three shadows
  the dark theme's lists; `headerDimOpacity` 0.6; `bodyDimOpacity` =
  `headerDimOpacity`; `headerControlsOpacity` 0.45; `bodyInset` 2;
  `headerReviewLink(Hover)` the 3 % / 7 % oklab mix of `headerText` into
  `pane`; `chromeFontSize` 11; no `motion` at all: `styles.css`'s timings
  (phase 2 removed `dividerIdle` — the divider grip is invisible at rest —
  and the flat `paneEase` / `paneMoveMs` / `paneZoomMs` keys, Contract 9).
  `animate` with a missing or malformed `easing` now means `--pane-ease`, and
  a missing `durationMs` 240 (was `--motion-ease`, 160).
- `motion` is the grid's only source of timings. It reads `move`,
  `zoom`, `dragReflow` (a preview's reflow, and the dragged card's snap and
  its glide back to the pointer), `dragShrink`, `enter` and
  `maximizeSiblings`; an entry missing from a present object does not run.
  `border`, `shadow`, `dim` and `controls` use `styles.css`'s values.
- `entering` plays `motion.enter` when the pane appears, whatever `animate`
  says. A pane that appears without it, or disappears, does so at once (the
  web's way). Maximize: the panes it covers sink to 0.97 over `zoom` and fade
  out over `maximizeSiblings.out`; restore: they rise back over `zoom` and
  fade in over `in` after its delay. The flying pane is on top and wears
  `paneShadowLift` until it lands; dividers are hidden from the start of a
  maximize or restore until it lands, then appear at once.
- Body: the terminal's body is the frame inset by `headerHeight` on top and
  `bodyInset` elsewhere, bottom corners rounded by `radius` (as
  `.terminal-surface-body`); the mock card and the review tint cover the
  chrome body (1 pt in), as `.terminal-chrome-body` does.
- Unfocused panes recede by a `canvas` veil at `1 − headerDimOpacity` over
  the header and `1 − bodyDimOpacity` over a native body (a web body dims
  itself). The header controls rest at `headerControlsOpacity` and show at 1
  while the header is hovered or the pane focused.
- Motion is additive: a pane whose destination changes mid-flight keeps the
  motion in flight decaying and adds the new one, so it bends instead of
  restarting; a retarget of a pane still moving eases in (`easing` with
  y1 = 0) so velocity stays continuous too. A scaled pane's scale is
  sampled about its center as drawn at every instant.
- Drag landings (`DragHover`): the 140 ms dwell as before, then a landing
  stays engaged at least 240 ms (one `--pane-move`) and lets go only 100 ms
  after the pointer left it. A new landing that dwells while another is
  engaged replaces it directly: `drag-hover` with the new zone follows the
  old one with no `zone: null` in between (one reflow from preview to
  preview). A release while a landing is still engaged commits it, as it is
  what shows.
- No drop guides or grip pills: the dragged card simply floats.
- `theme.terminal`: `palette` slots may be `null` or missing (that index
  keeps Ghostty's default); `cursorText`, `selectionBackground`,
  `selectionForeground` map to Ghostty's `cursor-text` and
  `selection-{background,foreground}`; `boldIsBright` (default true, xterm's)
  to `bold-color = bright`; `lineHeight` (default 1.1, the web terminal's) to
  `adjust-cell-height` (xterm multiplies the cell height, Ghostty adds a
  percentage: 1.1 → `10%`). The terminals' Ghostty app is built with an empty
  theme, so the package's default theme (Afterglow / Alabaster, chosen by the
  OS appearance and rendered after raum's lines) no longer overrides raum's
  colors, and `font-thicken` is off (the package's base turns it on; the web
  terminal does not thicken). A changed `theme.terminal` is pushed to every
  open terminal.
- Links: Cmd+click on an OSC 8 hyperlink or a URL Ghostty detects opens it
  with `NSWorkspace` for `http`, `https` and `mailto` only (the surface's
  open-URL delegate, so Ghostty never runs `open` itself); other schemes are
  ignored. No event: nothing for the web to do.

### Wave 4 assignments

**H — Native redesign and drag polish (`native-redesign`).** Owns
`native/RaumTerm/**`. Done when the package builds in release and `swift test`
passes.

**I — Web side of wave 4 (`grid-bridge-4`).** Owns `frontend/src/lib/nativeGrid.ts`
and its test, and `frontend/src/styles.css` (only rules under
`[data-native-grid]`). Sends whatever the new design needs in the snapshot,
reads motion timing from the merged CSS, and makes sure `dev`'s web layout
motion on the surfaces under see-through shell panes stays in step with the
native animation. Done when the frontend checks from assignment C pass.

## Wave 5 (in progress, parallel to wave 4): migration off the web terminal

Wave 4 is design. Wave 5 is the migration itself: agent panes stop having a
web terminal at all, and the backend takes over what the web terminal used to
provide (text for search and notifications, history, reboot snapshots). It
runs in parallel with wave 4 and therefore touches no file wave 4 owns
(`native/RaumTerm/**`, `frontend/src/lib/nativeGrid.ts`, `[data-native-grid]`
CSS). Everything that needs Swift is collected in wave 6.

Invariants every wave-5 agent must keep (these are the app's recovery
contracts; breaking one loses user work):

- **Quit flush.** On quit, everything debounced is written before exit.
- **Rehydrate-ready.** A pane does not decide spawn-vs-reattach before the
  backend says its session rows are known.
- **Snapshot GC keep-set.** Snapshots of sessions that still exist are never
  garbage-collected, including when the tmux server is cold after a reboot.
- **Recoverable teardown.** A failed recovery keeps the pane on its session
  behind the Recover overlay; it never silently spawns a fresh harness.
- **Session visibility.** Every live tmux session stays visible and closable.
- **Without the native library** (or with the opt-out key) the app behaves
  exactly as the plain web app does today.

### J — Agent panes without a web terminal (`headless-pane`)

Owns `frontend/src/components/terminal-pane.tsx`, its tests
(`terminal-pane*.test.tsx`), and a new `frontend/src/lib/headlessTerminal.ts`
with its test.

Today an agent pane drawn by the native grid still mounts an xterm (and its
Wraith renderer) underneath, idle, because `TerminalPane`'s spawn, reattach
and recovery logic is written against an xterm `Terminal`. Give that logic a
terminal that is not one: a small object with the surface `TerminalPane`
calls (the same idea as a null device), which renders nothing, parses
nothing, and reports the grid size the native terminal reports. A pane uses
it when the native grid is active and the pane is an agent kind; otherwise it
uses xterm exactly as today. Everything in `TerminalPane` that only makes
sense with a real web terminal (renderer reporting, web paste and key
handlers, copy-on-select, scrollback paging, backfill, snapshot scheduling,
the find bar's search addon) is skipped for a headless pane, not faked.
Overlays that are plain web UI (recover, waking cover, history, exit state)
keep working.

### K — Backend history and snapshots for native sessions (`backend-history`)

Owns `src-tauri/src/native_term.rs`, `src-tauri/src/commands/terminal/snapshot.rs`
and new files beside it, additive changes to `crates/raum-tmux/src/manager.rs`,
and setup wiring in `src-tauri/src/lib.rs`.

- **Seed on attach.** When a session starts being routed to the native grid
  and is not on the alternate screen, feed tmux's scrollback and screen
  (escape-preserving capture) to the grid before any live output, so a native
  terminal starts with its history. Alternate-screen sessions keep the
  existing first-size repaint.
- **Snapshots from tmux.** For sessions drawn natively, the backend takes the
  reboot snapshot itself: debounced on output activity, captured from tmux,
  written through the existing snapshot store, flushed on quit, and honoured
  by the existing GC keep-set. No web terminal is involved.
- **Replay after reboot.** When a recovered session is drawn natively, its
  stored snapshot is fed to the grid under the live screen, as the web path
  does for xterm.

#### Wave 5 clarifications (backend-history)

- **Seed = reset + capture.** A seed is one `raum_grid_feed` call: RIS,
  `CSI 3 J`, home, clear (inside synchronized output, DEC 2026), then up to
  10 000 history lines and every screen row of `capture-pane -e -J`, then the
  pane's modes (cursor visibility, keypad, wrap, insert, mouse, bracketed
  paste, scroll region, origin) and the cursor. It replaces whatever the
  terminal held, so re-seeding is always safe. Sent when a routed terminal
  reports its **first size** (instead of the old repaint nudge, which
  alternate-screen panes still get) and when a **new bridge** is built for a
  routed session whose size is known (instead of the old resize-only resync;
  the new bridge's attach paint is held and replaced).
- **The cut is exact** on the control transport: the route's output is held,
  the session's control clients are paused for the pane (`refresh-client -t
  <client> -A %N:pause`, from a tmux CLI call so the bridge's reply counter is
  untouched; the bridge ignores the `%pause`/`%continue` notifications), what
  was in flight drains into the hold, then ONE command list reads the modes,
  captures, and continues the clients. tmux reads no pane output inside one
  command list, so the capture holds exactly what the clients missed and they
  resume exactly after it (`crates/raum-tmux/tests/native_seed.rs`). Held
  chunks from before the cut are dropped, later ones follow the seed. The PTY
  transport has no pause; its cut is by timing only.
- **Snapshots follow the route.** While a session is routed, the backend
  writes its reboot snapshot from tmux (debounced 2 s on the bridge's
  activity stamps, 10 s staleness cap, 10 000 lines, halved on the 16 MiB
  cap; the normal buffer only, as the web does for alternate-screen panes)
  and `terminal_snapshot_persist` refuses the web's writes for it (answering
  `true`). Both writers take a per-session lock and check the owner inside
  it. A routed session without a live bridge (a recoverable ghost, an exited
  pane) is never captured over: its stored snapshot is what Recover falls
  back to. The quit flush writes pending native snapshots beside the
  frontend's flush, inside the same bound.
- **Replay = what the web shows.** The web shows a stored snapshot only when
  the session has no live pane to show: Recover pending after a reboot, or a
  resume that failed (`unavailable`/error paths in `terminal-pane.tsx`); a
  successful `--resume` shows the harness's own repaint, not the snapshot. The
  native terminal does the same: on `terminal-session-upserted` with `dead` and
  `recoverable_after_reboot` (rehydrate's recover job, reattach's recoverable
  teardown), and when a seed finds no tmux session, it is reset and shown the
  stored snapshot. The next live bridge re-seeds it from tmux. Each replay
  starts with a reset and jobs for one session run one at a time, so a
  terminal never shows a snapshot twice.
- **Not covered:** a session whose recovery spawns a *new* session id (the
  web's not-recoverable fallback, and shells after a reboot in wave 6) — the
  backend cannot link the old snapshot to the new terminal. Wave 6 needs the
  frontend to name the pair (a command such as `native_grid_replay_snapshot
  { sessionId, fromSessionId }` that feeds the old snapshot, then the
  `ESC[H ESC[J` boundary, before the new session's seed).
- **Swift (optional, wave 6):** nothing is required. A
  `raum_grid_reseed(session_id, bytes, len)` that applies a seed while keeping
  the user's scroll offset from the bottom would stop a bridge rebuild from
  jumping a scrolled-up terminal to the bottom; until then the seed goes
  through `raum_grid_feed`.

### L — Text features from the backend (`native-text`)

Owns `frontend/src/lib/scrollbackSearch.ts`, `frontend/src/lib/terminalSnippet.ts`,
their tests, and any new helper file beside them.

Cross-pane search and notification snippets read xterm buffers, so they see
nothing from a natively drawn session. For those sessions, read the text from
the backend instead (`terminal_capture_text` and the history capture), with
the same results shape, so search and snippets cover every pane again.
`isNativeBodySession` from `nativeGrid.ts` (read-only) says which sessions
are native.

## Wave 6 (in progress): native terminal features, then shells

Waves 4 and 5 are built and integrated. Agent panes have no web terminal any
more. Wave 6 gives native terminals the features the web terminal had, moves
shell panes onto native terminals too, and makes the native library part of
the build. After it, nothing in the grid is drawn by a web terminal when the
library is present.

The invariants listed under wave 5 still bind every agent.

### Contract 7: additions for wave 6

C ABI (Rust → Swift), added to `libRaumTerm.dylib`:

```c
// Search inside one terminal. query NULL or "" clears the search.
// direction: 0 = start a new search at the newest match, 1 = next (older),
// -1 = previous (newer). Results come back as a `search-result` event.
void raum_grid_search(const char *session_id, const char *query, int direction);
// Run an action on one terminal: "copy", "paste", "select-all", "clear",
// "scroll-to-bottom", "scroll-to-top". (Later waves add "focus", "blur",
// "rename" and "reference-copied".)
void raum_grid_perform(const char *session_id, const char *action);
```

Tauri commands (web → Rust): `native_grid_search { sessionId, query, direction }`
and `native_grid_perform { sessionId, action }`, thin wrappers over the above.

Events (Swift → Rust → web), added to contract 3:

| `type` | Fields | Meaning |
| --- | --- | --- |
| `search-result` | `sessionId`, `total`, `index` (0-based, -1 when none) | answer to `raum_grid_search` |
| `scroll-state` | `sessionId`, `scrolledUp` (bool) | sent when a terminal's viewport leaves or returns to the bottom |
| `file-drop` | `pane`, `tab`, `paths` (string array) | files dropped on a native body |
| `context-menu` | existing fields plus `area` (`header` or `body`); for `body` also `hasSelection` (bool) and `link` (string or null) | right-click; the web shows the matching menu |

Snapshot (contract 1): a shell tab with a session may now be sent with
`nativeBody: true`. Nothing else changes; `kind` already says what the pane
runs.

Keys in native terminals, by pane `kind`:

- Shift+Enter sends `ESC [ 1 3 ; 2 u` for `codex` and `ESC CR` for
  `claude-code` and `opencode` (what the web terminal sent; see the comment
  in `frontend/src/components/terminal-pane.tsx`). Shells keep Ghostty's
  default.
- Cmd+V with an image and no text on the clipboard sends Ctrl+V (`0x16`) for
  agent kinds, so the harness reads the image itself. Text pastes go through
  Ghostty's own paste (bracketed when the program asked for it).
- Option/Command editing chords must send what `frontend/src/lib/naturalEditingKeys.ts`
  sends; verify Ghostty's defaults against that table and bind what differs.

Clarifications (grid-bridge-6), additive:

- **Shell tabs.** Every tab with a session is sent with `nativeBody: true`,
  whatever the pane's `kind`, unless its pane is parked; a tab without a
  session stays `false`. That holds for hidden panes and in the cross-project
  spotlight, as for agents. `highlight: "file-drop"` and `reviewable` stay
  agent-only (the web shows neither on shells). Today `surfaces.tsx` never
  parks a shell (`isParkableKind`), so a hidden shell keeps its native
  terminal, scrollback included; if shells are ever parked, they are released
  and re-seeded from tmux like agents.
- **Which events count.** `search-result` and `scroll-state` are kept only
  for sessions the snapshot last *sent* marks native (set as it goes out, so
  a terminal's first events never race the backend's reply). When a session
  stops being native (tab closed, pane parked, grid torn down) its search
  result and scroll state are dropped at once, and later events for it are
  ignored until a snapshot names it again.
- **`search-result`.** `total` that is not a non-negative integer reads as
  0; `index` outside `-1 … total-1` reads as -1. The web exposes it as
  `nativeSearchResult(sessionId): { total, index } | null` and `scroll-state`
  as `nativeScrolledUp(sessionId): boolean` (`frontend/src/lib/nativeGrid.ts`,
  reactive per session). Web searches go through `nativeGridSearch(sessionId,
  query, direction)`; an empty query drops the stored result immediately,
  and the grid's answer to it (`total` 0) and any recount for the old query
  are ignored until the next non-empty search.
  `nativeGridPerform(sessionId, action)` wraps `native_grid_perform`.
- **`context-menu`.** `area: "body"` becomes the window `CustomEvent`
  `raum:native-pane-context-menu` with detail `{ paneId, tabId, sessionId,
  x, y, hasSelection, link }` (`NativePaneContextMenuDetail`); `sessionId` is
  the tab's session in the snapshot last sent (null if none; `tab` missing
  means the pane's active tab), `link` is null for a missing or empty string.
  `TerminalPane` listens for it. `x`, `y` must be window CSS px from the
  content's top-left, i.e. the webview's `clientX` / `clientY`. Any other
  `area`, or none (an older grid), is a header: the web tab menu, as before.
  An event without numeric `x` and `y` is dropped.
- **`file-drop`.** The session is the tab's (else the active tab's) in the
  snapshot last sent; `paths` keeps the non-empty strings. It goes through
  `fileDrop.ts` `pasteDroppedPaths`, the same call a web drop ends in:
  `terminal-focus-requested` for the session, then `terminal_paste_paths`
  with `mode` `harness` for agent kinds and `shell` (POSIX-quoted) for
  everything else, by the session's kind in the terminal store. It also ends
  a web drag highlight the webview started. Shell bodies should accept drops
  too (they get quoted paths). A web body needs no `file-drop`: the webview's
  own drop handler covers it. (Phase 2: the webview has no drop handler,
  highlight or preview any more; only the grid takes file drags, and shell
  paths are backslash-escaped instead of POSIX-quoted. See contract 9.)
- **Jump to a search hit.** The dock's scrollback hits for a native session
  come from tmux (`tmux-history` / `tmux-live`), whose line numbers do not map
  onto the terminal, so activating one runs `landOnNativeMatch(sessionId,
  query)`: a search with direction 0, which lands on the **newest** match in
  that terminal — not necessarily the hit picked when the pane has several.
  A session not native yet (the jump switched project, or its pane is coming
  back from parking) is searched once a snapshot routes it plus 300 ms for
  the seed; after 3 s without that the jump gives up. A first answer with
  `total` 0 is retried once after 600 ms (a seed's reset may have wiped the
  search). The highlight is cleared with `query: ""` after 4 s: the web never
  sees what is typed into a native terminal (`input` stays in Rust), so "until
  the user types" cannot be observed. Any `nativeGridSearch` on the session
  (the find bar), a new jump, or the session leaving the grid ends a jump
  without clearing. Needed from the grid: clearing a search removes the
  highlight and leaves the viewport where it is.
- **A shell's scrollback**, from the backend's side (`native_term.rs`,
  wave 5): when its tab becomes native, the terminal's first size report
  seeds it with up to 10 000 lines of tmux history plus the screen; while it
  is native the backend writes its reboot snapshot from tmux (2 s debounce,
  10 s cap, normal buffer) and refuses the web's writes. Hidden: kept (shells
  are not parked). Parked and shown again: the recreated terminal is seeded
  again, so history up to 10 000 lines returns. App restart with tmux alive:
  the reattached shell is seeded the same way. After a reboot (tmux gone) a
  shell respawns under a new session id and its old snapshot is not replayed
  into the new native terminal — the gap wave 5 names; it needs the pair
  command described there.
- **Broadcast from native terminals.** The web keeps
  `native_grid_set_input_mirror { sessionIds }` equal to the natively drawn
  sessions that are broadcast members while broadcast is on (sorted; `[]`
  when it is off), sends it only when that set changes, and sends `[]` when
  the grid is torn down. A forwarded `input` (`sessionId`, `base64`) is
  decoded as UTF-8 (streaming per source, so a character split across two
  events stays whole) and sent with `terminal_send_keys` to every *other*
  member — the web terminal's own rule (`terminal-pane.tsx`): broadcast on
  and the source a member; never back to the source, which Rust already
  wrote. A member drawn natively gets the keys through tmux, not through
  its terminal, so they never come back as an `input`; this needs Rust to
  forward only `input` events the library sent. The terminal's own replies
  and reports are stripped before the fan-out (`stripTerminalReplies`:
  focus reports, device-attribute / status / cursor-position / mode /
  kitty-flags / window reports, OSC colour replies, SGR and X10 mouse
  reports); a chunk of only those mirrors nothing.
- **`output-activity`** (backend-6) goes to `markOutput(sessionId)`, the
  stamp the web terminal's parser sets per frame, so output recency
  (auto-dock) covers natively drawn sessions. Not gated on the snapshot:
  output from a session that just left the grid is still output.
- **`pane` theme key** is `--terminal-bg` composited over `canvas` (it was
  over `--background`): the sheet lies on the app canvas, so a translucent
  terminal background now matches the web. `header` and the review-link
  headers follow it.
- **`native_grid_perform` actions** on the web side also include
  shell-native's `focus` and `blur` (backend-6 accepts them).
- **Style probes.** `readGridStyle`'s hidden structure and the selectors it
  reads are exported (`GRID_STYLE_PROBE_HTML`, `GRID_STYLE_PROBES`);
  `nativeGrid.test.ts` checks each probe still matches the `styles.css`
  rules it stands for and that the CSS's transitions, animation, opacities
  and scales read through `readGridMotion` give `FALLBACK_MOTION` exactly.
  Under reduced motion the snapshot's `motion` stays `{}` (and
  `paneMoveMs` / `paneZoomMs` 0), as the native side now relies on.

Clarifications (shell-native), additive:

- **Headless panes.** With the grid active, every agent pane is headless
  from mount (wave 5), and a shell pane once the grid routes its session
  (`isNativeBodySession`). A shell with no session yet, or one not routed,
  keeps xterm unchanged and drops it (no reattach) when its session is
  routed — at launch, or right after a new shell's spawn. Never back.
- **Keyboard hand-off (new `native_grid_perform` actions, needs Swift and
  the backend's whitelist).** `blur`: if a grid terminal is first responder,
  make the webview first responder. `focus`: make that session's terminal
  first responder if displayed. The grid moves the keyboard only when
  `focused` changes, so the web sends `blur` when a native terminal's
  find chord (the `global-search` binding, ⌘F, handed back as a `key` event)
  or the menu's Find… opens the find box, and `focus` when the box closes,
  after a menu action and after the jump-to-bottom button. Until both sides
  take them the calls are refused harmlessly: typing then needs a click into
  the find field, and a click on the terminal afterwards.
- **Find.** The box runs `nativeGridSearch`: direction 0 150 ms after each
  edit, Enter 1 (older), Shift+Enter -1 (newer), and `""` when the query is
  emptied or the box closes (only if it searched). It shows `index + 1 /
  total` only for the query it ran last. Native search has no case, regex or
  whole-word option, so the box shows no case toggle for it; its up arrow is
  "older match (Enter)", its down arrow "newer match (Shift+Enter)".
- **Body menu.** A pane answers `raum:native-pane-context-menu` matched by
  `sessionId` (else `paneId` = its cell and `tabId`), only while shown, at
  `x`/`y` relative to its own box. Copy (disabled without `hasSelection`),
  Paste, Select All, Clear and Scroll to Top run `copy` / `paste` /
  `select-all` / `clear` / `scroll-to-top`; Copy All copies the session's
  text from `terminal_capture_text` (normal buffer, then the alternate
  screen); Open Link opens `link`. Its click-away backdrop paints
  `rgba(0, 0, 0, 0.02)` over the pane, so the overlay scan reports it as a
  veil and the grid passes the clicks to it: a click beside the menu closes
  it instead of reaching the terminal, as on xterm.
- **Overlay scan.** `TerminalPane` marks its terminal host (empty on a
  headless pane) `data-terminal-host`; `findGridOverlays` uses it as the
  pane's structure boundary when there is no `.xterm`, so a headless pane's
  web overlays (find box, menu, jump button, Copied flash, exit / waking /
  Recover) are cut out of the native body. Before this they were not.
- **Reboot replay call site.** When reattaching the persisted session fails
  and the pane spawns fresh, it awaits `native_grid_replay_snapshot
  { sessionId: NEW, fromSessionId: OLD }` after `terminal_spawn` resolves and
  before it takes NEW (so before `onSpawned` puts NEW on the tab and a
  snapshot routes it). Called whenever the library is available
  (`nativeGridAvailable`), also while the pane still has xterm at that spawn
  (launch order: it drops xterm once the grid draws NEW, whose first seed
  then carries the old rows). Not on a shell's relaunch after exit (it starts
  clean, as on xterm), and not on the harness-only not-recoverable fallback
  of a reboot recovery. A failure or `false` changes nothing but the rows.

Clarifications (backend-6), additive:

- **Commands.** `native_grid_search` and `native_grid_perform` are sync and
  resolve once the call is made; a search's answer is the `search-result`
  event. An absent `query` is sent as `""` (the library always gets a
  string). Errors are strings that start with `invalid:` (direction not
  -1/0/1, unknown action, NUL in a string, empty session id),
  `unavailable:` (no library, no grid yet, or a library without that
  symbol — the symbols are optional, everything else keeps working) or
  `not-native:` (the latest snapshot does not draw that session natively,
  so no terminal would answer). Actions: the six above plus shell-native's
  `focus` and `blur`.
- **Events.** Rust keeps only `input` and `resize` events that carry a
  `sessionId`; every other event, known or not, reaches the web as
  `native-grid:event` unchanged, every field included (tested).
- **`terminal_capture_text`** takes an optional `lines`: history rows above
  the screen (`capture-pane -S -N`; 0 = the screen only). Without it, a grep
  (`query` set) captures 10 000 rows — exactly the window it already scanned,
  so its results do not change — and a raw capture the whole history, as
  before. A match's `row` still counts from the pane's oldest history row.
  Frontend use, if wanted: `fetchSessionTail`'s alternate-screen read could
  pass `lines: depth`.
- **Grep case folding** follows `RegExp(…, "gi")` (`textSearch.ts`):
  per UTF-16 unit, its upper case when that is one unit, and a non-ASCII
  unit never folds into ASCII. So `Ü`=`ü`, `Σ`=`σ`=`ς`, but `ß`≠`SS`,
  `ß`≠`ẞ`, `ſ`≠`s`, `K` (Kelvin)≠`k`, `İ`≠`i`. `scrollbackSearch.ts`'s own
  matcher for web buffers (`toLowerCase` + `indexOf`) differs in exactly
  such cases and reports columns into the lower-cased copy.
- **Bridge size.** A bridge opens at the native terminal's last reported
  size whenever the latest snapshot routes the session and its terminal has
  reported one (`native_term::bridge_size`). Reattach — and so respawn and
  self-heal — uses that size for its pre-attach resize, the alternate-screen
  bounce, the attach, the registry and a post-reboot placeholder, waiting up
  to 250 ms when the session is routed but its new terminal has not reported
  yet (a parked pane shown again). `terminal_provider_replace` starts the
  replacement at the old session's native size. Otherwise the webview's
  size, as before; the seed's resize stays as the safety net.
- **Alternate-screen seed** (replaces wave 5's "alternate-screen panes get
  no seed"). One command list, same pause/continue cut: the modes plus
  `alternate_saved_x/y`, the history (only when there is any), the normal
  screen tmux saved under the program (`-a`), and the frame. The seed is:
  reset, the normal rows, the cursor where the normal screen had it,
  `ESC[?1049h ESC[H`, the frame (trailing blank rows dropped), modes,
  cursor. When the program leaves (`?1049l`) the terminal shows the shell's
  history, screen and cursor exactly as tmux does. Before, a terminal that
  appeared while a shell was in vim or less got the program's repaint on its
  normal screen, kept it after the program left, and had no history. A
  terminal that just appeared is still nudged to repaint afterwards. A screen
  switch between lookup and capture retries once.
- **A shell's scrollback across a restart** (tmux alive; also parking and
  webview reloads): the newest 10 000 tmux rows plus the screen, within
  Ghostty's own scrollback limit. tmux keeps 100 000 rows; the web terminal
  could page further back from tmux on demand, a native one cannot yet.
  After a reboot: kept, once the web calls `native_grid_replay_snapshot`
  (below). Verified against tmux as the reference emulator
  (`native_seed.rs`, `replica_tests`): the seed fed into a second pane shows
  the same rows, colours and cursor, also after the program in it leaves the
  alternate screen.
- **Native input = webview keystrokes.** An `input` event goes through the
  same pre-write step as `terminal_send_keys` (`before_keystrokes` in
  `commands/terminal/io.rs`, one function for both): Enter arms activity
  recovery; Ctrl-C, or Escape while `Waiting`, aborts the turn, evicts
  parked permission writers and emits `agent-state-changed`. Keys are read
  as a terminal encodes them: legacy bytes, kitty keyboard protocol
  (`CSI 27 u`, `CSI 99;5 u`, `CSI 13 u`; releases ignored) and
  modifyOtherKeys; focus and mouse reports and bracketed-paste text are not
  keys. Writes per session are ordered (one writer task each).
- **Native input is read across events** (review fix). Ghostty reports
  each of its writes as an `input` event of its own, and a paste is three:
  `CSI 200~`, the text, `CSI 201~`. Events are stamped on arrival, and the
  session's one writer reads them in order with one `KeyReader` (`io.rs`;
  it lives and ends with the writer, so `forget` resets it) before
  `before_keystrokes`, which now takes the keys read. The webview still
  reads each `terminal_send_keys` run on its own (`Keystrokes::read`). The
  reader knows when it is inside a paste (so a pasted line break or `0x03`
  is never Enter or Ctrl-C), and carries a cut-off tail into the next event
  — an escape sequence short of its final byte, or the start of an end
  marker; at most 256 bytes, and a control byte inside a carried sequence
  still counts as its key. A run that ends in a lone ESC is the Escape key
  at once (a terminal writes each key whole). Recovery: an event that comes
  more than 1 s (plus 1 ms per KiB in it) after the previous one ends an
  open paste and drops the carry first, so a lost end marker leaves keys
  ignored only until the user pauses. Kitty keys on a non-Latin layout
  count by their base-layout key (`CSI 1089::99;5 u` is Ctrl-C). A writer
  lives only while its session does: it ends when the session is forgotten
  (queued input is dropped) or has no bridge with nothing queued, and input
  for a forgotten session is dropped on arrival for 60 s, so it starts no
  writer. Clipboard text (`terminal_paste_text`) loses its control
  characters except tab, LF and CR; a dropped path with a control character
  is not pasted (`terminal_paste_paths` pastes the rest and returns an
  `invalid:` error naming it).
- **`native_grid_set_input_mirror { sessionIds }`** (new): the natively
  drawn sessions whose input the web wants (broadcast); `[]` = off. For
  those, each written `input` is also emitted as `native-grid:event`
  `{ type: "input", sessionId, base64 }` (padded standard base64).
- **`output-activity`** (new event, `native-grid:event`): `{ type:
  "output-activity", sessionId }` for a natively drawn session while its
  output flows — the first chunk after a quiet second at once, then at most
  once a second; nothing while quiet. The web feeds it to `markOutput`.
- **`native_grid_replay_snapshot { sessionId, fromSessionId }`** (new,
  resolves `bool`): NEW continues OLD (a shell respawned after a reboot).
  OLD's stored snapshot (newest 10 000 rows) becomes NEW's earlier history:
  copied to NEW's snapshot at once if NEW has none (so OLD's file may go),
  put above NEW's rows inside every seed of NEW (after the reset: the old
  rows, one line feed per screen row to scroll them into history, home,
  then the seed — so it lands once, ahead of the seed and live output), and
  carried in NEW's own snapshots (dropped only if it does not fit the size
  cap). Await it after the spawn and before a snapshot marks NEW native; a
  later call is not forced onto a terminal already showing this run's
  output. Missing or unreadable snapshot: `false`, nothing happens.
- **Snapshot ownership** (fixes parking dropping a pending snapshot): the
  backend owns the reboot snapshot of every session drawn natively in this
  run, routed now or not, while its bridge lives — a parked pane is
  headless, so nobody else could write it. The web's write is refused while
  the session is routed; when it is not, a web write hands the snapshot
  back to the web (a web terminal draws it again). The quit flush covers
  every owned session.
- **Per-session cleanup:** `cleanup_harness_session` calls
  `native_term::forget_session`, which drops the session's route, size,
  output slot (set to 0 first, so a bridge still holding it falls back to
  the webview), queued job, snapshot ownership and schedule, input queue,
  mirror membership and continuation.
- **Seed fixes:** the seed settles tmux on the terminal's latest size on
  every poll and, if the size changed while it ran, resizes once more
  through the resize lock; jobs of one session never run concurrently (a
  worker retires under the queue's lock); the drain before the cut ends at
  the bridge's in-band `%pause` (`ControlBridgeHandle::delivered_past_pause`,
  exact), with the 50 ms quiet wait only as a fallback after 500 ms.
- **`library_path()`** implements native-build's final rule below:
  `.build/out/Products/Release/` in-tree (debug only), the app bundle's
  `Contents/Frameworks` with the Ghostty resource bundle required, and
  `RAUM_NATIVE_TERM_DYLIB` compiled into debug builds only.

Clarifications (native-features), additive:

- **Symbols.** `raum_grid_search` and `raum_grid_perform` exactly as above;
  any thread (they hop to the main thread). Unknown actions and sessions
  without a terminal do nothing.
- **`blur` / `focus`** (`raum_grid_perform`, the keyboard hand-off for web
  UI over a native terminal). `blur`: a grid terminal that is first
  responder gives it to the webview, and the grid leaves the keyboard there
  until `focus`, a press in any pane, or the snapshot's focus moving to
  another pane. Meanwhile no snapshot pulls it back into the same pane's
  terminal (also when that pane's active tab changes), and a key that still
  finds a grid terminal first responder is handed to the webview before it
  is dispatched. `focus`: the session's terminal takes the keyboard back if
  its pane is the snapshot's focused pane with that session active, the
  terminal is shown, the window is key and no tab label is being edited;
  otherwise nothing happens (the hand-off stays).
- **Drag shrink** (contract 6): the native panes shrink by
  `motion.dragShrink.scale` (0.965 if the entry has no `scale`), and not at
  all when `motion` has no `dragShrink` (reduced motion), as the web
  surfaces do. Without a `motion` object, `styles.css`'s 0.965.
- **Search is Ghostty's own**, read from Ghostty 1.3.1's `ScreenSearch`:
  literal, ASCII case-insensitive (no case, regex or whole-word option),
  soft-wrapped rows joined, every match highlighted. `index` 0 is the
  newest (bottom-most) match. Direction 0 restarts the search and selects
  the newest match; 1 selects the next older, -1 the next newer; selecting
  scrolls the match into view. Stepping **does not wrap**: past the oldest
  (or newest) the selection stays and the same result is answered. With
  nothing selected, -1 selects the oldest. Every call is answered with one
  `search-result`; a session without a terminal, and an empty or NULL
  query (which removes the highlights and leaves the viewport where it is),
  answer `total` 0, `index` -1. The package does not pass Ghostty's own
  counts on, so the grid counts by reading the terminal's text the same way
  (non-overlapping matches), and recounts at most every 400 ms while output
  arrives, sending `search-result` when `total` or `index` changed (new
  matches at the newest end move `index` older with the match it marks).
  The first selection of a new search waits 100 ms for Ghostty's search
  thread; a step sent sooner goes after it. A terminal torn down while
  searched (tab closed, pane parked) answers `total` 0, `index` -1.
- **`scroll-state`** comes from Ghostty's scrollbar: `scrolledUp` is
  `offset + len < total`. A terminal starts at the bottom and sends nothing
  until it leaves it; one torn down while scrolled up sends `false`.
- **`file-drop`.** The native terminal view registers for file URLs, so the
  webview no longer sees file drags over a native body (it gets the drag's
  leave when it moves onto one). While files hover a harness pane's native
  body the grid draws the web's file-drop look itself (ring, glow, dimmed
  body); never on shells, as on the web. `tab` is the tab whose session's
  terminal took the drop; `paths` are the absolute paths of the file URLs
  (other URLs are ignored). Shell bodies take drops too.
- **`context-menu` on a body**: a right click or a Control-click. No native
  menu shows and no right button reaches the program (also with mouse
  reporting on), as the web's `contextmenu` did; `focus` is still sent
  first, as for any press. `hasSelection` is Ghostty's. `link` is the link
  Ghostty reports under the pointer (an OSC 8 hyperlink, or a URL while
  Command is held), else an `http(s)` URL in the row under the pointer
  (xterm's `WebLinksAddon` pattern, wide characters counted as two cells);
  only `http`, `https` and `mailto` links are reported, else `null`. A
  header right click now carries `area: "header"`.
- **Keys** (all native terminals unless named). Shift+Enter (Return or
  keypad Enter, Shift alone) in `codex` sends `ESC [ 1 3 ; 2 u`, in
  `claude-code` / `opencode` `ESC CR`; Cmd+V (Command alone) in those three
  with an image and neither a string nor a URL on the clipboard sends
  `0x16`, and so does the `paste` action. Both are sent as the session's
  input, bring the viewport to the bottom, and are skipped while an input
  method composes; shells keep Ghostty's keys. The editing chords are
  Ghostty keybinds for every kind: `alt+arrow_left` `ESC b`,
  `alt+arrow_right` `ESC f`, `alt+backspace` `ESC DEL`, `alt+delete`
  `ESC d`, `super+arrow_left` `0x01`, `super+arrow_right` `0x05`,
  `super+backspace` `0x15`. Ghostty already bound the two Option arrows
  (`esc:b`/`esc:f`) and the three Command chords; Option+Backspace and
  Option+Delete were unbound and are new. All seven are bound explicitly
  (`text:` with every byte escaped), so the bytes do not depend on
  Ghostty's defaults; the tests check them with `ghostty_config_trigger`.
  Command chords still go to the web keymap except copy, paste, select
  all and the line-editing ones, as before.
- **Scrollback.** `scrollback-limit = 33554432` (32 MiB) for every native
  terminal. A cell is 8 bytes, so that is ~34 000 rows of a 120-column pane
  and ~16 000 of a 250-column one: the 10 000-line seed at any realistic
  width plus as much again of live output, where Ghostty's default (10 MB)
  already cuts a wide pane's seed. A cap, not an allocation.
- **Copy-on-select**, as the web terminal: on the release of a mouse
  selection in any native terminal (agent or shell), not after a double or
  triple click and not when blank, plain text to the general pasteboard.
  Ghostty's own `copy-on-select` is off (it wrote a selection clipboard
  nothing reads). The web's Shift-keyup copy has no counterpart: Ghostty has
  no keyboard selection by default. There is no "Copied" flash.
- **`clear`** is Ghostty's `clear_screen` (screen and scrollback, as
  Cmd+K): it clears the terminal only, not tmux; the next seed brings the
  history back.
- **Package.** `RaumTerm` now also depends on the package's `GhosttyKit`
  product (the C API): reading text for counts and the row link. The C
  surface is read from `TerminalSurface`'s private `surface` property by
  reflection; a test pins that field. If an update moves it, search still
  highlights and steps but answers `total` 0, `index` -1, and the body
  menu's `link` comes only from Ghostty's hovered link; nothing else uses
  it (Copy, copy-on-select and `hasSelection` use the package's public
  API, Copy All is the backend's), and nothing crashes.
- **Chrome fades** (contract 6's `motion.border`, `shadow`, `dim`,
  `controls`): the snapshot's timing for the focused edge, the elevation
  cross-fade, the recede veils and header fill, and the header controls;
  `styles.css`'s for a key a present `motion` leaves out; none when
  `motion` is `{}` (reduced motion).

### Wave 6 assignments

Five agents in parallel, same shared rules as before. Another session is also
working in this worktree on the app's design (sidebar, icons, themes); do not
touch files outside your list and do not "fix" files you did not change.

**M — Native terminal features (`native-features`).** Owns `native/RaumTerm/**`.
Search, perform actions, scroll-state and file-drop events, the body context
menu event, the per-kind keys above, and whatever a shell needs from a native
terminal (a sensible scrollback limit, selection and copy behaviour matching
the web terminal's copy-on-select).

**N — Shells and find on the web side (`shell-native`).** Owns
`frontend/src/components/terminal-pane.tsx` and its tests,
`frontend/src/lib/headlessTerminal.ts` and its test,
`frontend/src/components/terminal-grid/pane-find-overlay.tsx`.
Shell panes become headless under the native grid, like agent panes. The find
bar drives native search for a headless pane. The in-pane context menu and the
jump-to-bottom button work for headless panes through the new commands and
events.

**O — Snapshot and events on the web side (`grid-bridge-6`).** Owns
`frontend/src/lib/nativeGrid.ts` and its test, `frontend/src/lib/fileDrop.ts`
and its test, `frontend/src/lib/scrollbackSearch.ts` and
`frontend/src/lib/terminalTextSource.ts` and their tests.
Shell tabs with a session are sent as native bodies. The new events are
handled (file drop through the existing drop logic, scroll state and search
results exposed to the pane, the body context menu). Jumping to a search hit
in a native pane uses native search to land on it.

**P — Backend for wave 6 (`backend-6`).** Owns `src-tauri/src/native_term.rs`,
the command list in `src-tauri/src/lib.rs`, `src-tauri/src/commands/search.rs`,
and the reattach/respawn files under `src-tauri/src/commands/terminal/` as
far as the size item needs. The two new commands and event forwarding; an
optional `lines` argument on `terminal_capture_text`; Unicode case folding in
the backend grep; opening a rebuilt bridge at the native terminal's last
reported size; and confirming wave 5's seeding and snapshots are correct for
shell sessions (normal screen, real scrollback).

**Q — Build integration (`native-build`).** Owns `Taskfile.yml`,
`.github/workflows/**`, `src-tauri/tauri.conf.json`, `src-tauri/build.rs`,
`docs/**`, and `native/README.md`. The native library is built by `task dev`
and `task build`, bundled into the macOS app with its resource bundle, and
built and tested in CI. Reports what `native_term.rs` must do to find the
library inside a bundled app (that file is P's). Evaluates building Ghostty
from source instead of the prebuilt binary and writes down the steps and
cost, without running that build.

Clarifications (native-build), additive:

- **Where the library is.** In development: the package's build output,
  `native/RaumTerm/.build/out/Products/Release/` — `libRaumTerm.dylib`,
  `RaumTerm_RaumTerm.bundle` and `GhosttyKit_GhosttyTerminal.bundle` side by
  side. That is the directory `swift build --show-bin-path` reports for
  `task native:build`'s flags (checked on disk; `.build/release` is a symlink
  SwiftPM keeps to it, not a separate copy). In the release `.app`:
  `Contents/Frameworks/libRaumTerm.dylib`, with
  `Contents/Resources/RaumTerm_RaumTerm.bundle` (the chrome font) and
  `Contents/Resources/GhosttyKit_GhosttyTerminal.bundle` (Ghostty's shell
  integration and terminfo). `task native:stage` copies those three to
  `native/RaumTerm/.build/bundle/` and writes `tauri.native.conf.json` there;
  `task build` and `release.yml` pass it to `tauri build --config`. It is not
  in `tauri.conf.json` because tauri-build checks every
  `bundle.macOS.frameworks` dylib on every macOS cargo build (check, clippy,
  test, rust-analyzer), which would then fail without the Swift build.
- **Swift Build only.** The library is built with
  `--build-system swiftbuild` (Taskfile, CI, release). Its generated
  `Bundle.module` tries `Bundle.main.resourceURL` (the app's
  `Contents/Resources`), then `Bundle(for:).resourceURL`, then
  `Bundle.main.bundleURL`, then traps. The older native build system's tries
  the `.app` root (code signing forbids content there), then an absolute
  path on the build machine, then traps. `GhosttyTerminal` calls
  `Bundle.module` when it starts its first terminal, so a wrong layout is a
  crash, not a missing font. `native:stage` refuses a library without Swift
  Build's accessor. (`GridFonts` looks its bundle up without `Bundle.module`
  and finds it in either layout.)
- **`library_path()`, for the owner of `native_term.rs` (final rule).**
  When the chosen path does not qualify, load nothing (web path).
  - **Release builds** (`not(debug_assertions)`) load only from their own
    bundle: `Contents/Frameworks/libRaumTerm.dylib`, found as below, and
    only if `Contents/Resources/GhosttyKit_GhosttyTerminal.bundle` is a
    directory (otherwise log an error and stay on the web path rather than
    load a library that will trap). No environment variable and no
    source-tree path is consulted: an environment variable must never
    choose the code a shipped app loads, and the source-tree path is the
    build machine's.
  - **Debug builds**, first rule that applies:
    1. `RAUM_NATIVE_TERM_DYLIB` set and non-empty: that path, nothing else.
    2. Running from a bundle (`cargo tauri build --debug`): the bundled
       library, exactly as in a release build.
    3. Otherwise (`cargo tauri dev`, `cargo run`, tests):
       `CARGO_MANIFEST_DIR/../native/RaumTerm/.build/out/Products/Release/libRaumTerm.dylib`,
       with the same pre-check against the `GhosttyKit_GhosttyTerminal.bundle`
       beside it. (In development `Bundle.module` can only be finding it
       through `Bundle(for:)`, i.e. the loose dylib's directory: none of
       Swift Build's other candidates points into `.build`. Inferred from
       the dev app working, not tested in isolation.)

  Running from a bundle is decided from the executable path at run time:
  canonicalize `std::env::current_exe()`; its parent directory is named
  `MacOS`, that one's parent `Contents`, and that one's parent has the
  extension `app`. The bundled library is then
  `<exe>/../../Frameworks/libRaumTerm.dylib` and the resource bundle
  `<exe>/../../Resources/GhosttyKit_GhosttyTerminal.bundle`. A release
  binary not running from a bundle loads nothing. Signed releases also run
  with the hardened runtime, whose library validation loads only libraries
  signed by the same team; Tauri signs the bundled one.

## Wave 6b: deep history on demand, parked shells, no global shortcuts

Decided by the owner on 2026-12-01: memory comes first, and scrolling further
up must still bring older history back.

### Contract 8: history on demand

A native terminal starts with the newest 10,000 rows from tmux (the seed).
tmux keeps up to 100,000. When the user scrolls to the top of what the
terminal holds, the backend seeds it again with a deeper window, and the view
stays on the same content.

- Event (Swift → Rust, handled in Rust like `input` and `resize`, not
  forwarded to the web): `history-request { sessionId }`. Sent when the
  viewport reaches the top of the terminal's scrollback because the user
  scrolled there. Sent once per arrival; sent again only after the viewport
  has left the top and come back, or after a deeper seed has landed.
- Rust keeps a history depth per session: 10,000 at first, plus 10,000 per
  request, up to tmux's history limit. A request when tmux has no older rows
  than the terminal already holds does nothing. The depth goes back to 10,000
  when the terminal is recreated (parking, restart).
- C ABI, optional symbols: `raum_grid_seed_begin(const char *session_id)` and
  `raum_grid_seed_end(const char *session_id)`. Rust calls them around the
  bytes of a seed that replaces a terminal's content. Swift records where the
  viewport is (rows above the bottom of the content) at begin and puts it back
  at end, without a visible jump, and keeps an active search and selection
  where it can. A seed of a terminal that sits at the bottom stays at the
  bottom.
- The terminal's scrollback limit must hold the deepest window.

Shell panes are parked like agent panes (hidden for 30 s). Coming back, the
terminal is refilled from tmux and deeper history loads on scroll.

Clarifications (backend-history), additive:

- **Interface (agreed with native-history, superseding the one-argument
  begin):** `void raum_grid_seed_begin(const char *session_id, int64_t
  rows)`, end unchanged. `rows` is the history rows above the screen the seed
  carries: tmux rows captured, plus a continued session's rows estimated at
  the terminal's width, or, for a stored-snapshot replay, its rows at that
  width minus the screen. `history-request` is `{ type, sessionId, rows,
  maxRows }`: `rows` is what the terminal holds above its screen, `maxRows`
  the most history rows a seed into it can carry at its width. Both are read
  when present; a bad value counts as absent. `history-release { type,
  sessionId }` is Rust's too. Neither event is ever forwarded to the web.
- **Idempotent.** Requests made while a deeper seed waits in the session's
  job queue collapse into one; a request that arrives while a deeper seed
  runs is dropped (it was made against the rows that seed is replacing). A
  request also does nothing when the terminal holds all that can be reached,
  when no seed has landed in the terminal yet, on the alternate screen, and
  for a session without a live pane: no seed, no begin/end.
- **Begin/end around every seed**, not only those that replace content the
  user is reading: the first seed of a new terminal, a re-seed for a rebuilt
  bridge, a deeper seed, and the replay of a stored snapshot. End tells the
  library a seed landed. Order, under the route's gate lock: begin (after the
  capture), the whole seed in one `raum_grid_feed`, end, then the live chunks
  held after the cut. Never around a hold released without a seed (a failed
  seed, the alternate-screen repaint nudge).
- **Framing** of every seed, replays included: it starts with `ESC c
  ESC[?2026h ESC[3J ESC[H ESC[2J` and its last bytes are `ESC[?2026l`.
- **Size.** 100,000 rows of typical agent output (120 columns, a few SGR runs
  per row) is ~13.7 MB of seed (tmux's capture of it takes ~0.6 s, before
  begin); escape-dense output (highlighted diffs) can be two to three times
  that. A 10,000-row step is a tenth.
- **Depth** (`seed::History`, one per terminal route). It starts at 10,000.
  A request is a job in the session's queue (never on the main thread). It
  asks tmux for `#{history_size}` and `#{alternate_on}`. Nothing is assumed
  about what the terminal still holds: live output past the library's limit
  evicts its oldest rows while tmux keeps them. Its own rows are `rows` minus
  the continued history shown above (without `rows`: what the last seed
  carried). The reach is tmux's history size, capped at `maxRows`. If the
  terminal's own rows reach that, the request does nothing. Otherwise the
  depth becomes its own rows + 10,000, never less than the depth already
  was, capped at the reach, and the terminal is seeded again. Once the cap
  binds, a terminal that lost rows gets a fresh capture at the same depth,
  also when tmux's history is unchanged (a seed that landed before the
  library gave the terminal room for it): the library sizes the terminal by
  the seed's `rows` and its cooldown paces repeats. A re-seed for a rebuilt
  bridge takes the depth, not more.
  - A request made after a deeper seed has been handed to the library is
    queued, also while that job still runs its post-seed resize; only one
    made while the seed itself is under way is dropped.
- **`history-release`**: the depth goes back to 10,000. If the terminal was
  deep (depth, or the last seed's rows with the continued history, above
  10,000), an ordinary re-seed is queued; with `rows` at most 10,000 the
  library returns it to its small surface.
- **Lifecycle.** The depth lives on the route. A recreated terminal starts at
  10,000: parked and shown again, the grid rebuilt, an app restart, or a new
  session id after a reboot. A bridge rebuilt under the same terminal keeps
  it (webview reload, recovery, respawn in place). It goes with the route
  (parking, `forget_session`).
- **tmux at its limit drops a tenth at once**, so a full pane holds 90,000
  to 100,000 rows, not a steady 100,000.
- **Chunked capture.** A deep window is captured in 10,000-row chunks inside
  the seed's one command list (`TmuxManager::capture_seed_window`, and the
  normal-buffer history of `capture_seed_alternate`), so it is still one
  exact cut. Measured: single 95,000-row captures grew a tmux server from 85
  to 243 MiB, and tmux kept that memory (each deeper capture raised its
  high-water mark further). Chunked: 85 → 102 MiB, in the same time. Seams:
  a two-row probe per boundary finds lines a boundary cuts inside a wrapped
  row, and those are joined again; each chunk ends with an SGR reset and an
  OSC 8 close, the state the next chunk starts from. If tmux trims its
  history between the lookup and the cut, the capture fails and the seed
  retries.
- **Continued history** (`native_grid_replay_snapshot`) sits above the new
  session's rows only in a seed that reaches back to its first tmux row.
  While the session has more history than the window, the old rows wait.
  While all of tmux's history fits (`maxRows`), the request that reaches
  back brings them, also when the terminal already holds every tmux row.
  Every seed starts with a reset, so they are never shown twice, and they
  are never dropped. They do not count toward the depth.
  - Only their text and colours are kept: printable text, line breaks, tabs
    and SGR, with `CSI n C` turned into spaces. Modes, cursor addressing,
    erases, OSC/DCS strings and single-byte escapes are dropped, so a web
    terminal's snapshot of an nvim with mouse and focus reporting no longer
    turns those reports on in the new shell.
  - They survive an app restart while tmux lives. They are written at the
    start of the new session's own snapshot, ended by an OSC no terminal
    knows (`ESC]7700;raum-continued-above ESC\`; a continuation strips it
    with every OSC), and read back from there on the first lookup after a
    restart. No extra file: they go when that snapshot goes (a kill, the boot
    GC of a session that no longer exists) and stay while it stays.
- **Post-seed resize**: after every seed with a bridge and a tmux session,
  tmux is sized to the terminal again through the resize lock (it was
  skipped when the terminal's size looked unchanged, which missed A → B → A
  with the seed's unlocked settle landing last).
- **Alternate screen**: never deepened. A re-seed keeps the window for the
  normal buffer under the program.
- **Reboot snapshot: unchanged.** The newest 10,000 rows plus the screen,
  plus continued history, whatever the depth. It is re-captured every 2–10 s
  while output flows, and only a reboot needs it.
- **Two-phase capture of a deep window** (`seed_blocking`). The hold, and
  the time tmux serves no other pane, are those of a 10,000-row seed at any
  depth.
  - Before the hold, with live output still flowing to the terminal:
    `TmuxManager::capture_seed_head` takes the rows older than the newest
    10,000, one tmux call per 10,000-row chunk, so other panes are served in
    between. Rows are addressed from the oldest one
    (`-S '#{e|-:N,#{history_size}}'`, expanded by tmux when the command
    runs), so output arriving between calls moves nothing. The rows are
    converted to CRLF there too.
  - At the cut, under the pause: `capture_seed_after` takes the rest in one
    command list with the continue, so the cut stays exact.
  - tmux keeps no count of rows ever written: only `#{history_size}`,
    `history_bytes` and `history_all_bytes`, none monotonic. A trim at the
    limit drops a tenth of the history at once and moves every absolute row
    by exactly that step, and once enough output refills it the size shows
    nothing. So the cut, in its one command list, re-reads every head
    chunk's last 16 rows. Each must be where the head found it, and at none
    of the places one or more trim steps earlier, which is where its true
    rows would be after a trim. Otherwise the attempt is repeated in one
    phase (the chunked single command list), without counting against the
    seed's attempts. That covers blank or repeating seam rows (they match a
    step earlier too, which is ambiguous).
  - Also refused: every seam is one line repeated; the history shrank (a
    clear); the width or the history limit changed. Each head call also
    checks the rows before it against the previous call.
  - Tested with real tmux (limit 300, step 30): two trims refilled to the
    same size over identical rows, and over rows repeating with the trim's
    step; a clear-history refilled past the old size; a resize. The two
    phases still work at the limit when nothing moved.
  - Not detectable: more rows trimmed between the head and the cut than the
    head's last row offset (about 80,000 rows of output in that second at a
    100,000 limit), with every seam's content recurring exactly that far
    below, while repeating at none of the shorter trim steps.
  - A tmux that does not expand formats in `capture-pane -S` (checked once
    per manager by a probe that only an expanding tmux answers with exactly
    one row) always uses one phase.
  - `run_seed` holds early, as before, for a new bridge's seed (its attach
    paint must never show) and for seeds of at most 10,000 rows; a deeper
    seed holds after its first phase.
  - The alternate screen (no deepening there) uses one phase.
- **Cost** (debug build, 120 × 40 pane, agent-like output, tmux 3.7b;
  `deep_history.rs` `deep_seed_cost`, `native_seed.rs` `deep_seed_bench`):

  | window | seed | before the hold (no pause) | held: cut + build |
  | --- | --- | --- | --- |
  | 10,000 | 1.4 MiB | — | ~75 ms |
  | 20,000 | 2.8 MiB | ~80 ms | ~77 ms |
  | 50,000 | 6.9 MiB | ~330 ms | ~93 ms |
  | 95,000 (full) | 13.1 MiB | ~690 ms, in 9 calls of ~75 ms | ~79 ms |

  In one phase the full depth held output for ~0.7 s of capture plus
  ~0.13–0.17 s of build, with tmux serving no other pane for the capture.
  The held part is tmux-bound: the cut's command list run by the tmux CLI
  alone takes 71–85 ms on the same (loaded) machine, so a release build only
  shortens the ~14 ms build. tmux's memory stays at ~90 MiB either way. A
  second tmux pane, standing in for Ghostty, parsed the full seed in
  ~0.6–0.8 s, after the hold.
- **`rows` in `raum_grid_seed_begin`** is exact for tmux's rows (tmux counts
  them: the window up to tmux's oldest row, or from the head's first row to
  the cut). The continued history's rows are counted at the terminal's
  width the way a terminal lays them out (wide characters two columns,
  combining marks none, a wide character that does not fit moves down).
- **A new terminal's first seed waits for its size.** The library first
  reports a new surface's default size (47×16), then its real one ~30 ms
  later. A terminal no seed has landed in waits until its size has held for
  50 ms (at most 300 ms) before its seed resizes tmux, so tmux never reflows
  its history to the default and the program never repaints at it. A
  bridge rebuilt for such a terminal (un-parking) waits the same way
  (`bridge_size_soon`) before it opens at the terminal's size.

Clarifications (native-history), additive:

- **`history-request`** is `{ type, sessionId, rows, maxRows }` on the grid
  callback (main thread), both always sent. `rows`: the scrollback rows above
  the screen (Ghostty's scrollbar `total - len`). `maxRows`: the most history
  rows a seed into this terminal can carry at its width — what the deepest
  surface holds less the screen and 10,000 rows of headroom (~207,000 at 120
  columns, so tmux's 100,000; ~94,800 at 250; ~86,000 at 305); the backend
  caps the depth at it. It is sent when a scroll of the
  user's moves the viewport up while at most one screen of rows is left
  above it (a prefetch band, so the deeper rows usually land before the
  edge). The user's: a wheel or trackpad scroll (momentum included), any key
  in the terminal (Ghostty's Shift+Page Up and friends) or `raum_grid_perform`
  `scroll-to-top`, within 0.6 s before the move. Once per arrival: disarmed
  after sending, re-armed when the viewport is at the bottom or more than two
  screens below the top, or by a seed that made the content taller; and none
  within 3 s of the last unless a seed landed since. Never on the alternate
  screen, without scrollback, at the bottom, for a terminal not shown, while
  a seed is open, on a seed's own scrollbar report (the first within 0.5 s
  of its restore), nor for a search step, output, a resize or scrollback
  trimming. The package draws no scrollbar, so there is no scrollbar drag.
- **`void raum_grid_seed_begin(const char *session_id, int64_t rows)`**
  (changed: `rows` added) / `raum_grid_seed_end`: any thread, return at
  once, never wait for the main thread. `rows` is the number of history rows
  above the screen the seed carries, all of them (a continued session's
  included); 0 or less = unknown, the terminal keeps its surface. Begin reads the viewport's rows as
  text on the caller's thread (Ghostty's terminal lock, sub-millisecond); the
  distance kept is taken at the restore from the terminal's last scrollbar
  report, i.e. the last frame before the seed froze the screen (a wheel
  scroll just after begin is kept, not undone). The order of
  backend-history's note is required: begin, the seed's bytes (any number of
  `raum_grid_feed` calls), end, then the held live output. A begin while the
  last seed has not settled yet continues its window (the viewport kept is
  still the first one's); end without begin is ignored. Watchdogs give a
  window up after 10 s without end or 3 s from end without a restore:
  everything held goes out, the terminal is no longer frozen.
- **How the swap stays invisible: synchronized output.** Every seed turns
  DEC 2026 on right after its RIS and its last bytes turn it off. While a
  seed window is open the library keeps the last 8 bytes back and drops a
  closing `ESC[?2026l`; it sends one itself once the viewport is back. While
  2026 is on Ghostty builds no frame (checked: no scrollbar report arrives
  during it), so the old frame stays on screen through the reset, the replay
  and the scroll. Live output fed after end is held in the library (at most
  8 MiB) and delivered right after that `ESC[?2026l`, in order. The restore:
  wait off the main thread until Ghostty has parsed the seed, then on the
  main thread `scroll_to_bottom` and `scroll_page_lines:-N` (N = rows below
  the viewport at begin, in steps of 30,000). Ghostty runs those actions on
  its IO thread, a moment after the call, so the library reads the viewport
  every 2 ms (at most ~120 ms) until it shows the rows read at begin, or has
  at least moved off the seed's bottom, and only then ends synchronized
  output. A terminal at the bottom gets `scroll_to_bottom` and no wait.
  Limit, measured: Ghostty ends synchronized output by itself ~1 s after it
  began, so a seed whose parsing plus restore takes longer than that (a
  100,000-row escape-dense seed may) can show one frame of its bottom.
- **Momentum.** Wheel and trackpad scrolls that arrive between begin and the
  restore are held (at most 256) and replayed in order right after it, while
  synchronized output still hides them: the first new frame already carries
  them, the coast continues from the same rows, nothing fights or jumps. The
  cost is a pause of the scroll for the parse and restore (milliseconds for
  10,000 rows).
- **Search** after a seed: Ghostty's search does not survive RIS (checked:
  stepping afterwards sticks on the newest match). An open search is started
  again over the new content, recounted and reported (`search-result`), and
  keeps its selected match by index — a deeper seed only adds older matches,
  so the newest-first order is unchanged. The match is selected again inside
  the freeze, after Ghostty's 100 ms first-selection wait, and the viewport is
  then put back over it, so the view does not move. Periodic recounts skip a
  terminal while it is being seeded.
- **Selection**: RIS clears Ghostty's selection (checked) and the package
  cannot set one, so a selection does not survive a seed; nothing stale is
  left (`hasSelection` is false, copy-on-select copies nothing).
- **Scrollback limits (owner's decision): 32 MiB for every terminal, more
  only for a terminal the user digs into** (`ScrollbackTiers`,
  `TerminalScrollback`). Ghostty's limit is bytes of page memory, ~12.66
  bytes per column per row (measured: 1,476 B/row at 117 columns, 2,970 at
  235, 3,856 at 305), allocated as rows arrive and freed by a reset or
  teardown. The base, 32 MiB, holds ~22,000 rows at 117 columns and ~11,000
  at 233: live output beyond it evicts the oldest rows, which stay in tmux
  and come back through this contract. Ghostty fixes the limit when it
  creates a surface (a later configuration does not change it, checked), so
  a terminal that needs more gets a new surface:
  - **Confirmed by backend-history-2** (2026-12-02): the two-argument
    `raum_grid_seed_begin`, `maxRows` (depth = min(own + 10,000, tmux,
    `maxRows`)), and `history-release` (handled in Rust: depth back to
    10,000 and an ordinary re-seed). Rust sends `rows` > 0 for every seed it
    can count, replays included.
  - **Which.** Per seed, from `rows`: unknown keeps the surface; up to 20,000
    rows (ordinary depth, below) the smallest tier that holds rows + screen
    (the base, except where 32 MiB holds fewer — ~260+ columns for 10,000
    rows — and the seed would be evicted at once); deeper the smallest of 64, 128, 192, 256, 320 MiB that
    holds rows + screen + 10,000 rows of headroom at the current width
    (100,000 rows: 192 MiB at 117 columns, 320 MiB at 250). Capacity is
    estimated at 12.7 bytes per column plus 16 per row with 1 MiB aside;
    every tier measured holds 2–3 % more than estimated when written at the
    pane's width. A different limit than the terminal has means a rebuild,
    also downwards, so a base-depth seed shrinks a deep terminal back.
  - **How the rebuild stays invisible.** Each limit has its own Ghostty app
    (a `TerminalController`, ~0.25 MB, made when first needed, dropped when
    no terminal uses it; theme pushes go to all of them). At begin the
    library queues the seed and everything after it for the session, and
    holds its resize reports back. On the main thread it builds a second
    view on the same session, hidden under the terminal's (the session's
    output goes to the new surface from then on; the screen keeps the old
    surface's last frame, which still takes keys and the pointer; scrolls
    wait). A new surface starts at Ghostty's default size (47 x 16) for
    ~30 ms; once it has reported the pane's size and then a scrollbar of that
    height (its terminal has been resized), or after 0.4 s, the queued seed is
    replayed into it through the normal path above (freeze, restore, end of
    synchronized output). Its first scrollbar report after that is a frame
    of the restored rows: on the next main-queue turn the library draws that
    frame into the new layer (`ghostty_surface_draw`, synchronous on the
    main thread, checked) and, in one Core Animation transaction, shows the
    new view, removes the old one and moves the keyboard; then it frees the
    old surface and lets resize reports through again, with the final size
    if the pane was resized meanwhile (once). Timeout without that report:
    0.3 s. The new surface's focus is set to the old one's at creation, so
    the cursor does not change. Tested on real surfaces: same rows in view,
    no resize reaches tmux, keyboard follows, old surface freed, swap driven
    by the frame (not the timeout), shrink back, a resize during the swap
    reported once. What a person sees is not verifiable in tests.
  - **`history-release`** `{ type, sessionId }` (new, optional for the
    backend): a terminal on a surface above the base whose viewport has been
    at the bottom for 3 minutes while shown says so once (again only after
    it left the bottom). The backend may reset that session's depth to
    10,000 and seed it with `rows` 10,000; the library then rebuilds it at
    32 MiB. Ignored, the terminal keeps its surface until it is parked or
    recreated (then it starts at the base anyway).
  - **Memory** (measured, a pane of 1000 x 400 pt on a 2x display): once per
    process ~145 MB (Ghostty, Metal, fonts; stays until exit); each Ghostty
    app beyond the first ~0.25 MB. Per terminal, idle: ~36 MB — ~18 MB of
    frame buffers (three IOSurfaces of the pane's pixels, 6 MB each; they
    scale with the pane's area: ~6 MB at 500 x 300 pt, ~108 MB at 2000 x
    900 pt) and ~15 MB of other per-surface state — plus its scrollback as
    it fills: +7 MB after a 10,000-row seed of plain text (43 MB), at most
    the cap (32 MiB). A hidden terminal keeps all of it until it is parked
    (30 s). Since panes split one window, the frame buffers of all visible
    panes together are about three times the window's pixels (~115 MB for
    a 2000 x 1200 pt window, however many panes), and the rest is per pane:
    ten visible panes after their first seed ≈ 115 + 10 x (15 + 7) ≈ 335 MB,
    at most 115 + 10 x (15 + 33.5) ≈ 600 MB on the base, plus the 145 MB
    once. A deepened terminal adds its tier instead of 32 MiB (100,000 rows:
    192 MiB at 120 columns, 320 MiB at 250), and during its swap a second
    surface (~15 MB plus its frame buffers and the seed) for a fraction of
    a second.
  - **A new surface's default size never leaves the library.** Every new
    Ghostty surface first reports its default size (47 x 16 at 2x) for
    ~30 ms before the pane's. The library holds a new terminal's size
    reports from before its surface exists until one equals the surface's
    real size (known after its first layout in a window), and sends that
    one; a real size equal to the default reports too; after 0.5 s without
    the matching report the latest held one goes out; a terminal that never
    gets a window holds nothing and its wait ends with it. Rebuilds hold
    reports the same way. The backend need not special-case the default.
  - **Ordinary depth (review 7).** Seeds of up to 20,000 rows (the first
    10,000 plus up to 10,000 of a continued session's history) get no
    headroom: a continued shell goes back to the 32 MiB base where it fits
    (to the tier that holds it where not, ~140+ columns), and
    `history-release` is sent only by a terminal whose last seed was deeper
    than that, so a release always shrinks it. A seed that begins while the
    last one is still settling gets its tier too (the window continues; the
    first view is kept). The settling watchdog firing during a rebuild
    shows the new surface instead of leaving the old one frozen. An open
    search's match is re-selected from the nearer end and only within 500
    steps (else the selection is dropped and reported as none).
- **Contract 7 behaviour changed by the wave 6 review fixes** (native side):
  bytes the grid types for a key it rewrites (Shift+Enter, image paste) go
  through the surface's own input (Ghostty's `text:` action), queued behind
  keys typed before them (before, they could overtake them; tested).
  `blur` starts a hand-off only when a grid terminal had the keyboard, and
  the hand-off belongs to that terminal: the focus moving to any other
  terminal — another tab of the same pane included (Cmd+T, Cmd+W) — or that
  terminal going away ends it, and the newly focused terminal takes the
  keyboard (replaces native-features' "also when that pane's active tab
  changes"). A search step sent while a new search's first selection waits
  is queued behind it instead of firing it early. Recounts of an open search
  back off with their own cost (20x the last count's time: ~1 s at 100,000
  rows, at most ~5 % of the main thread), and run once more right after a
  search starts and after `clear`. Tearing the grid down answers open
  searches with `total` 0, `index` -1. `lineHeight` is clamped to 0.5–4.

### Wave 6b assignments

**R — History on demand, native side (`native-history`).** Owns
`native/RaumTerm/**`.

**S — History on demand, backend (`backend-history`).** Owns
`src-tauri/src/native_term.rs`, `src-tauri/src/commands/terminal/native_seed.rs`,
`native_snapshots.rs`, additive changes in `crates/raum-tmux/src/manager.rs`
and its tests.

**T — Parked shells and removal of global shortcuts (`shortcuts-parking`).**
Owns `frontend/src/components/terminal-grid/surfaces.tsx` and its tests, and
every file the global-shortcut feature lives in (Rust, frontend, config,
docs), except the three files S owns.

## Wave 7 (after wave 6 is confirmed in the app)

Decided by the owner on 2026-12-01:

- **No dead code is kept.** The plain-web fallback goes, and everything only
  it used.
- **Linux is retired immediately.** No final release; remove Linux from
  builds, bundles, CI, releases and docs.
- **The Rust layout model is deleted** (done: `crates/raum-core/src/layout/`).
  The web store stays the owner of the layout.
- **The legacy PTY transport is removed** (`RAUM_TERMINAL_TRANSPORT=pty`,
  `pty_bridge.rs`, `portable-pty`).
- **The native library is required.** If it is missing or fails to load, the
  app shows an error screen that says the install is damaged and to reinstall.

The inventories this wave works from were written to the session scratchpad
(`dead-code-frontend.md`, `dead-code-backend.md`); re-run them after wave 6,
since line numbers moved.

Two things must be built before the web chrome can be deleted: the native
grid reads its look (motion, shadows, dimming, header height, tab font size)
from the web chrome's CSS and hidden header, and the tab context menu and
rename field are hosted in that hidden header. Move the values to plain CSS
variables and make the menu stand alone first.

### Wave 7 phase 1 (started 2026-12-01, parallel to wave 6b)

Four agents. Wave 6b agents are still editing `native/RaumTerm/**`,
`src-tauri/src/native_term.rs`, `commands/terminal/native_seed.rs`,
`native_snapshots.rs`, `crates/raum-tmux/src/manager.rs` and
`frontend/src/components/terminal-grid/surfaces.tsx`; nobody in phase 1
touches those.

- **U — `dead-frontend`**: what is dead today in `frontend/`, outside the
  files V owns.
- **V — `native-look`**: the two prerequisites. The native grid's look comes
  from plain CSS variables, and the tab menu and rename field stand alone.
  Owns `frontend/src/lib/nativeGrid.ts` and its test, `frontend/src/styles.css`,
  and `frontend/src/components/terminal-grid/**` except `surfaces.tsx`.
- **W — `dead-backend`**: what is dead today in Rust, and the legacy PTY
  transport. Sole owner of `src-tauri/src/lib.rs` and `src-tauri/Cargo.toml`
  once `shortcuts-parking` has finished with them.
- **X — `linux-retire`**: Linux out of CI, releases, bundles, packaging,
  icons, docs, the frontend's Linux-only UI, and the Linux-only Rust files.

Clarifications (native-look), additive:

- **The grid's look is design tokens.** Every value the native grid takes
  from the CSS is a custom property on `:root` in `styles.css`, listed in
  `GRID_TOKENS` (`nativeGrid.ts`); the light theme still overrides
  `--pane-shadow` and `--pane-shadow-focus`. `readGridStyle` /
  `readGridTheme` read them off the grid root with `getComputedStyle(…)
  .getPropertyValue` (colours through the existing engine resolver). Nothing
  reads a web chrome rule or element any more: `GRID_STYLE_PROBE_HTML`,
  `GRID_STYLE_PROBES`, `measureHeaderHeight`, the keyframe search and
  `REVIEW_LINK_HEADER*` are gone (this supersedes "Style probes" in the
  grid-bridge-6 clarifications and the "CSS source" column of contract 6:
  read the token instead). The web chrome rules use the same tokens, so they
  cannot drift while they exist (`nativeGrid.test.ts` checks it); phase 2
  deletes the rules and keeps the tokens.
- **New tokens.** Motion: `--pane-drag-reflow` 200ms, `--dnd-pane-shrink`
  0.965 (was used undefined, with a fallback), `--pane-enter` 280ms,
  `--pane-enter-opacity` 0 and `--pane-enter-scale` 0.96 (`@keyframes
  pane-enter` reads them), `--pane-sibling-scale` 0.97, `--pane-sibling-out`
  140ms, `--pane-sibling-in` 220ms, `--pane-sibling-in-delay` 100ms,
  `--pane-fade-ease` ease-out, `--pane-border-fade` 180ms,
  `--pane-elevation-fade` 240ms with `--pane-elevation-ease` ease,
  `--pane-dim-fade` 180ms, `--pane-controls-fade` 150ms. Recede:
  `--pane-header-dim-opacity` and `--pane-body-dim-opacity` 0.6,
  `--pane-controls-opacity` 0.45. Metrics: `--pane-border-width` 1px,
  `--pane-header-height` 32px (`headerHeight` = it + the border),
  `--pane-body-inset` 1px (`bodyInset` = it + the border),
  `--pane-tab-font-size` 11px. Colours: `--pane-review-link-header(-hover)`,
  `--pane-divider-idle` (removed in phase 2 with `dividerIdle`: the divider
  grip is invisible at rest). Unchanged: `--pane-ease`, `--pane-move`,
  `--pane-zoom`, `--pane-shadow(-focus, -lift)`, `--pane-gap`,
  `--pane-radius`, `--accent-split`.
- **The snapshot is unchanged**, except that the ten theme keys the Swift
  side never decoded are no longer sent: `header`, `headerBorder`,
  `paneSheen`, `headerFocused`, `headerTextFocused`, `headerTextMutedFocused`,
  `tabTextFocused`, `tabActiveFocused`, `tabIdleFocused`, `tabHoverFocused`
  (contract 1's and contract 6's text about them is superseded). Verified in
  WebKit for every catalog theme, with and without reduced motion and a
  mounted pane: the theme equals the pre-token code's byte for byte, key
  order included; the web chrome's computed styles are unchanged (0 of 2,076
  values differ, dark and light). (`dividerIdle` and `--pane-divider-idle`
  were removed in phase 2.)
- **The tab menu and the rename field stand alone**
  (`terminal-grid/tab-menu.tsx`, `tab-menu-store.ts`). A `context-menu`
  event whose `area` is `header` (or absent) opens the menu at `x`, `y` for a
  tab of a layout pane, outside the spotlight (as before: spotlight frames
  have no menu). Same items under the same rules: Rename…; Copy session
  reference (agent panes); Review… (an agent tab with a session). It is drawn
  once, portaled to `document.body`; menu and field are opaque cut-outs, and
  the menu's click-away backdrop paints `rgba(0, 0, 0, 0.02)` (a veil), so a
  click beside the menu closes it instead of reaching a terminal. Keyboard:
  the menu takes focus; ↑/↓, Tab/Shift+Tab, Home/End, Enter/Space, Escape. A
  right-click does not move the keyboard, so the menu sends `blur` when it
  opens and `focus` for the focused pane's session when it closes, except
  after Rename… (the field sends `focus` when it closes) and Review… (the
  picker claims the keyboard). Rename… opens a web field in the pane's header
  strip, just left of the pointer: the web does not know where the native
  label starts. The native double-click rename is unchanged. The web tab
  (`tab-item.tsx`) opens the same menu and field and only keeps room for the
  field. Changed: the old menu closed when the pointer left it; this one
  closes on a click outside or Escape.
- **Native side, optional:** a "begin rename" for a pane's tab (for example a
  `native_grid_perform`-like call taking `pane` and `tab` that runs
  `GridHeaderView.beginRename`) would let Rename… use the native in-place
  field, aligned with the label; the web field stays until then.
- **Review fixes (wave 6).** Broadcast strips more terminal replies: DCS
  (XTVERSION, XTGETTCAP, DECRQSS), kitty graphics APC (`ESC _ G … ST`), every
  numbered OSC reply — OSC 52 included, it answers a clipboard read (a paste
  arrives as bracketed paste) — and the title reports, `CSI … t` with any
  number of parameters (mode 2048's in-band size report has five),
  XTSMGRAPHICS and XTQMODKEYS. A find bar open on a session owns its search:
  `nativeSearchResult` carries the `query` it answers and `jump` when a dock
  jump ran it; the bar takes such a query over and searches it as its own,
  which ends the jump, so nothing clears it on a timer, and it shows counts
  only for its own query. The input mirror is sent once when the grid starts
  (often `[]`), so a webview reload ends a stale broadcast mirror.
- **Review fixes (wave 7, frontend).** Supersede the matching text above:
  - *Search answers.* A `search-result` names no query, and the terminal
    recounts the running search while output arrives, so the web ties an
    answer to its search by the call: the grid answers a search before
    `native_grid_search` returns (all on the main thread, the event first).
    While a call is in flight its answers are held; when it returns, the
    newest is the new search's and the older ones (recounts of the search
    before) are dropped. A call that fails never reached the terminal: the
    answer held is the old search's. If the grid ever stopped answering
    inside the call, a `query` (or sequence number) echoed in `search-result`
    would be needed instead.
  - *Dock jumps.* `nativeSearchResult.jump` is the jump's id (a new one per
    `landOnNativeMatch`), not `true`. A find bar takes over only jumps made
    while it is open; one opened after a jump starts empty and leaves it to
    its timed clear.
  - *Tab menu keyboard.* The menu still sends `blur` when it opens over the
    native grid. When it (or its rename field) closes, `focus` goes to the
    focused pane's terminal only if a grid terminal held the keyboard when
    the menu opened (the webview was not first responder: WebKit fires
    `blur` / `focus` on the window); otherwise focus returns to the web
    element that had it (an open find bar, say). Nothing is moved when the
    user put the keyboard elsewhere meanwhile.
  - *Tab menu placement.* The menu and the field close when the view, the
    drawn panes' rects, the maximized pane or the grid root's box change
    (the field commits, as when left), and the field also when the web tab
    strip holding its tab scrolls. The tab menu and a pane's body menu are
    never open together: either opening closes the other.

### Wave 7 phase 2 (after phase 1 and wave 6b are integrated)

The web terminal and web grid chrome, the output channel to the webview, web
snapshots, the "library is optional" handling (required library, error
screen), and the dead Swift per-pane API.

Order: dead-today items; the two prerequisites above; CI's lint job moves from
Ubuntu to macOS (clippy has never checked the macOS-only code in CI) before
Linux-only Rust goes; the release workflow's Linux build entry and its
required-platform entry go in one commit; the web terminal last.

- Delete the web grid's chrome and the per-pane web terminal code, once the
  library is a guaranteed part of the build and the user has confirmed shells
  on native terminals. This removes the plain-web fallback, so it is a
  deliberate step, not a cleanup.

### Contract 9 (phase 2): the backend without a web terminal

Written by `p2-backend` (2026-12-02). Owner decisions: macOS 26+ only, the
native library is required, no web-terminal fallback, no shims. Supersedes
every earlier text about the web path, `terminal_park`, web snapshots,
"hand the session back to the webview" and `native_grid_available`.

**(a) Removed from the backend.** Each is gone from `generate_handler!`; a
frontend `invoke` of one fails with Tauri's "command not found".

| Removed | Frontend callers to delete | Instead |
| --- | --- | --- |
| `onData` (`Channel`) argument of `terminal_spawn`, `terminal_reattach`, `terminal_respawn_dead`, `terminal_self_heal` | `terminal-pane.tsx` (every `new Channel`) | nothing: a session's output goes to its native terminal while a snapshot routes it (`nativeBody: true`) and is dropped otherwise. Activity, OSC 9, pane context, snapshots and `output-activity` see every chunk either way. An `onData` key still sent is ignored by Tauri, so the frontend may drop it after the backend. |
| `terminal_resize` | `terminal-pane.tsx`, `lib/terminalResize.ts` | the native terminal's `resize` grid events (Rust). The `cols`/`rows` of spawn and reattach stay: the size a session starts at before its terminal reports one. |
| `terminal_paste_text` | `terminal-pane.tsx` (xterm Cmd+V, `pasteFromClipboard`) | `native_grid_perform` `paste` |
| `terminal_park` | `terminal-grid/surfaces.tsx` and its test | parking is `nativeBody: false` alone. The bridge keeps running (activity, OSC 9, snapshots, `output-activity`); showing the pane again routes it and its terminal is re-seeded from tmux. Un-parking needs no reattach (one still works: it rebuilds the bridge and re-seeds). |
| `terminal_snapshot_persist`, `terminal_snapshot_load`, `terminal_snapshot_delete` | `lib/terminalSnapshotPersistence.ts` and test, `surfaces.tsx` `flushTerminalSnapshotNow`, `quitFlush.ts` `flushAllTerminalSnapshotsNow` | the backend writes the reboot snapshot of **every session with a live bridge** (no longer only those the grid has drawn), from tmux, 2 s debounce / 10 s cap; the quit flush writes the pending ones; replay into a native terminal is unchanged (Recover pending, a seed that finds no tmux session, `native_grid_replay_snapshot`). |
| `native_grid_available` | `nativeGrid.ts` `askAvailability`, `OPT_OUT_KEY` | `native_grid_status`, (b) |
| `terminal:bridge-lost` from a failed channel send | — | still emitted, same shape `{ sessionId, exitCode }`, when the session's tmux client exits unexpectedly |
| `ReconnectResult.recoverable` | none (not read) | `historyStatus: "unavailable"` is the only "keep it behind Recover" answer, as before |

Stays, unchanged unless noted: `terminal_spawn`, `terminal_reattach`,
`terminal_respawn_dead`, `terminal_self_heal` (minus `onData`; see (b) for
the refusal), `terminal_kill` (see (d)), `terminal_list`,
`terminal_send_keys`, `terminal_paste_paths`, `terminal_pane_context`,
`terminal_pane_context_batch`, `terminal_capture_history` (`terminalTextSource.ts`),
`terminal_capture_text`, `terminal_open_external`, `terminal_reconcile`,
`terminal_rehydrate_ready`, `app_quit_flush_done` (the frontend's other
debounced writers still flush on `app-will-quit`), `native_grid_apply`,
`native_grid_set_overlays`, `native_grid_destroy` (now: release every route,
output is dropped until the next apply routes it), `native_grid_search`,
`native_grid_perform`, `native_grid_set_input_mirror`,
`native_grid_replay_snapshot`. Events: `native-grid:event`,
`terminal-session-upserted` / `-removed`, `agent-session-removed`,
`terminal:process-exited`, `terminal:bridge-lost` (client exit only),
`app-will-quit`, `rehydrate:complete`.

**(b) The library is required.** New command `native_grid_status` (sync,
no arguments) resolves `{ loaded: boolean, reason: string | null }`. The
library is loaded once per process, at app setup on the main thread; the
command answers that result. `loaded: false` comes with `reason`, one English
sentence naming what is wrong — the library or Ghostty's resource bundle
missing at a named path, a release build not running from its `.app`, the
loader's error, or a symbol the library lacks — and the frontend shows its
full-window error screen ("raum's installation is damaged; reinstall raum",
with `reason` as detail) instead of the grid. Every `raum_grid_*` symbol of
contracts 2, 7 and 8 is required (`create`, `apply`, `feed`,
`set_overlays`, `destroy`, `search`, `perform`, `seed_begin`, `seed_end`);
a library missing one does not load. While not loaded:

- `native_grid_apply`, `native_grid_search`, `native_grid_perform` answer
  `Err("unavailable: …")`. `native_grid_apply` resolves `null` when it
  applied (it no longer resolves a boolean);
  `native_grid_set_overlays` / `native_grid_destroy` do nothing.
- `terminal_spawn`, `terminal_reattach`, `terminal_respawn_dead`,
  `terminal_self_heal` refuse at once with `Err("unavailable: the native
  terminal library is not loaded")`: no tmux session is created, attached,
  respawned or killed. The frontend must not mount panes behind the error
  screen anyway; this makes it structural.
- Everything else runs as usual: the app starts, boot rehydrate and
  reconcile adopt and list sessions (they only read and track), every tmux
  session stays as it is, `terminal_kill` still closes what the user closes.
  A pending "restart the terminal server" (accepted in an earlier run) is
  not carried out and stays pending until a launch with the library.

**(c) Event shapes.**

- `output-activity` (`native-grid:event` `{ type, sessionId }`) is now sent
  for **every session with a live bridge** while its output flows (leading
  edge, then at most once a second), routed or not, so a parked shell that
  prints counts as active and is not auto-docked. Before, only routed
  sessions sent it.
- `search-result` is `{ type, sessionId, query, total, index }` (agreed
  with `p2-swift`). `query` is a string, always present: the query of the
  search the answer describes, byte for byte as `raum_grid_search` received
  it (no trimming, no case folding).
  - The answer to a call that ends the search (query NULL or `""`):
    `query: ""`, `total` 0, `index` -1.
  - Recounts while output arrives, and the update after a seed (contract 8's
    restore): the running search's query.
  - A call for a session without a terminal, or with no grid: the call's
    query (NULL → `""`), `total` 0, `index` -1.
  - A terminal (or the whole grid) torn down while searched: the ended
    search's query, `total` 0, `index` -1.
  - Unchanged: every call is answered on the main thread before
    `raum_grid_search` returns, and events stay in order. So the newest
    answer whose `query` equals the web's current query is the current
    state; an answer with another query is stale (an older search's recount)
    and can be dropped. This supersedes the "ties an answer to its search by
    the call" rule of the wave 7 frontend review fixes.
  - Rust forwards every field unchanged (tested with a `query` fixture).
- **Search steps wrap** (supersedes "Stepping does not wrap" in
  native-features' contract 7 clarifications), as the web terminal's find
  did: with the oldest match selected, direction 1 selects the newest
  (`index` 0); with the newest selected, -1 selects the oldest
  (`total - 1`). With exactly one match a step leaves it selected. The
  answer already carries the wrapped `index`; Ghostty's own selection lands
  ~100 ms later (its search restarts, the same wait as a new search's first
  selection; steps sent meanwhile queue behind it). An uncounted search (text
  unreadable) still passes steps to Ghostty, which stops at the ends.
- Theme (contract 1/6): the grid no longer reads `paneEase`, `paneMoveMs`,
  `paneZoomMs`, `stateWorking`, `stateErrored` (`danger` alone; no
  fallback to it), `dividerIdle` (the divider grip is invisible at rest) or
  the old `divider` spelling, and the web sends none of them. Of `motion` it
  now reads every value the web sends, including `enter.opacity`,
  `enter.scale` and `maximizeSiblings.scale` (`--pane-enter-opacity`,
  `--pane-enter-scale`, `--pane-sibling-scale`); with `motion` present but
  without `maximizeSiblings` (reduced motion) the covered panes just hide,
  with no sink.
- Nothing else changes in contract 3's events.

**(d) Sessions stay visible and closable (orphan gaps).**

- **A close is serialized after a reattach in flight.** `terminal_reattach`
  (and so `terminal_respawn_dead`, `terminal_self_heal`) holds a per-session
  lifecycle lock for its whole run (a second reattach of the session
  meanwhile still answers `Err("reattach-in-flight")` at once, as the old
  in-flight guard did, now before anything else). `terminal_kill` still detaches the
  session at once (registry, tracked row, both removal events) and
  marks it closing; then, once any reattach / Recover / self-heal in flight
  for it has finished (waited for at most 10 s; only a wedged tmux holds it
  longer), it removes again whatever that call put back (bridge, ghost,
  tracked row), deletes the snapshot (after any snapshot write in flight)
  and kills the tmux session — a placeholder or a resumed harness included.
  While the mark is set the reattach surfaces nothing and starts no resume;
  it answers `Err("closed")` when it finds the close at its start, before
  creating a placeholder or before launching a resume (a placeholder
  already being created when the close begins is reaped). Worktree,
  project and merge removal take the same lock, then detach before killing.
- **Event order.** Every surfacing of a session (`terminal-session-upserted`
  from reattach, ghost resurfacing, relocation, adoption) runs atomically
  against the start of a close and is skipped while the close runs and for
  60 s after it: no upsert of a session follows the first
  `terminal-session-removed` of its close. A second removal may follow
  (when an in-flight reattach had put something back); removals are
  idempotent.
- **`Err("closed")`** (exactly that string) from `terminal_reattach`,
  `terminal_respawn_dead` or `terminal_self_heal` is final: the frontend
  shows nothing and spawns nothing (never the fallback spawn); the removal
  event drops the tab.
- **Reconciler**: never adopts a session that is being closed or whose
  close finished in the last 60 s, nor one tmux no longer has when it is
  probed.
- **Quit** waits (at most 6 s, only while any close is under way) for the
  closes to finish, so the session the user closed is killed before exit.
  So a tab closed during reattach, Recover or self-heal leaves no session
  behind. The frontend keeps calling `terminal_kill` for a closed tab's
  session as today.
- **tmux timeouts** (`raum_tmux::bounded`). Every tmux call has a budget
  (queries 5 s, server birth/kill 15 s, captures of up to 10 000 rows 20 s,
  deeper ones 60 s) and is killed past it with `TmuxError::Timeout`, which
  never reads as "no server" or "session gone": the pane-death monitor
  keeps watching, and nothing is killed or forgotten because tmux was slow.
  - `terminal_reattach` (listing, the reboot placeholder's `new-session`,
    and the in-place harness launch of a resume), `terminal_respawn_dead`
    (pane check) and `terminal_self_heal` (through reattach) answer `Ok`
    with `historyStatus: "tmux-timeout"` and a `message` (review 9, A3).
    Not "exited", not "gone": the session may be running. The pane stays on
    its session and offers to try again (a reattach); it shows no exit
    code, offers no Relaunch and spawns nothing.
  - A harness launch tmux did not confirm keeps the session (placeholder or
    harness, its bridge, its tracked row) and is marked unconfirmed. The
    next reattach of that session, plain or resume, takes the resume path
    and looks at the pane first: a launch that landed (alive, not the
    placeholder) is committed and nothing is launched again; a placeholder
    still waiting, or a harness that exited, is launched into. Retry is
    therefore safe to repeat.
  - `terminal_spawn` fails with an error starting `tmux-timeout:`
    when `new-session` timed out (the session may exist after all: the
    reconciler adopts it into the dock once tmux answers) or when the
    harness launch timed out (the session is kept, tracked and announced,
    so it is in the dock). The frontend does not retry such a spawn on its
    own.
  - `server_restart_status` / `tmux_version_status` send
    `live_sessions: null` when the sessions could not be counted.
  - A control-mode attach that has not synced after 15 s is killed and
    reported as `terminal:bridge-lost`, so the pane retries. So is a client
    that does not take a write (keys, a resize) within 5 s: writes never
    block past that, and a teardown never waits for a write.
- **Dead adopted orphans.** The reconciler adopts a live tmux session whose
  pane has exited as `dead: true`, `project_slug: null`,
  `recoverable_after_reboot: false`. The backend side works today and is
  unchanged: `terminal_kill` closes such a record (ghost, tracked row,
  tmux session); placing it reattaches, the pane-death monitor sees the
  dead pane and sends `terminal:process-exited` (the pane's exit overlay),
  as for any program that exited. Frontend half: the dock must list dead
  records too (project-less ones in every project's dock, like live ones),
  marked as exited, closable with ×.

Frontend, as built (`p2-frontend`, 2026-12-02):

- **No web terminal.** xterm.js, Wraith, every addon, web scrollback, web
  snapshots, the web resize pump, the output `Channel` and the web grid
  chrome (headers, tabs, dividers, drag visuals, projected frames) are gone,
  with their packages. `TerminalPane` is the controller of one tab: the
  session lifecycle (rehydrate gate, attach slot, spawn / reattach / reboot
  recovery / Recover / self-heal / relaunch, bridge-loss recovery), the
  overlays, the find box, the in-pane menu, the font-zoom chords and the
  registry entry. Spawn, reattach and recovery send the size the pane's box
  holds (`calculateTerminalDimensions`); a hidden pane sends the size it
  measured last, and one that never had a box (another project's, hidden
  since launch) sends no `cols`/`rows`, so tmux keeps its size.
- **Attaches are bounded** (rev8): every spawn, reattach, Recover, self-heal
  and bridge recovery runs in an attach slot (`attachScheduler.ts`, focused
  pane first), and a hidden pane recovers a lost bridge only once it is
  shown. A tmux restart that drops every bridge recovers the shown panes,
  three at a time; the rest follow as the user shows them.
- **`closed` is final** (contract 9 (d)): a reattach, Recover or self-heal
  refused as `"closed"` does nothing more: no fresh spawn, no error, no
  retry. The removal event drops the tab.
- **tmux did not answer in time** (rev9 A3): a reattach, Recover or
  self-heal answered `historyStatus: "tmux-timeout"`, or a spawn rejected
  with `tmux-timeout: …`, shows a quiet "tmux is not responding" cover with
  Retry, which repeats that call. No exit overlay, no Relaunch, no spawn of
  its own (a box change does not retry the spawn), nothing killed.
  `live_sessions: null` in the server-restart notices reads as "couldn't
  count them", never 0.
- **Library status first.** `app.tsx` asks `native_grid_status` and shows
  the bare canvas until it answers. `loaded: false` renders only
  `NativeLibraryError` with the reason ("reinstall raum", "your sessions keep
  running in tmux"); a failed call, or none within 5 s, renders its other
  case ("couldn't check", with Reload); a late `loaded: true` still mounts
  the app. A snapshot refused as `unavailable:` turns to the first case; any
  other refusal is told in a toast after three in a row. The grid is mounted
  only once the answer is `loaded: true`, so no pane mounts behind the error
  screen.
- **Parking** is `nativeBody: false` only: a surface hidden for
  `PARK_HIDDEN_AFTER_MS` with a session parks its tab; its `TerminalPane`
  stays mounted, so un-parking does no reattach. Agent and shell panes alike.
- **Search answers** are matched on the echoed `query`: only answers whose
  query equals the search the web sent last for the session are state. A
  find box's search on a session that is parked runs again (direction 0)
  once the grid draws the session again and its seed had
  `SEARCH_JUMP_SEED_MS`, unless the web searched the session meanwhile.
- **Spotlight panes** go out with `spotlight: true` (layout and `orphan:`
  panes), their tooltips' first line the project's name. The web drops every
  chrome event for one (`tab-select`, `tab-close`, `tab-new`,
  `pane-minimize`, `pane-maximize-toggle`, `pane-close`, `pane-review`,
  `pane-reference`, `tab-rename`, a header `context-menu`), and for any pane while the
  spotlight is on; `focus` focuses in place.
- **Rename** from the tab menu is `native_grid_perform(sessionId, "rename")`
  (the grid's in-place editor); the web rename field is gone, and a tab
  without a session offers no Rename….
- **Keyboard** (`keyboardHandoff.ts`): a web element that takes keys (a
  field, or anything in a dialog or menu) that gains focus while a grid
  terminal holds the keyboard gets it (`blur`); when it goes and nothing
  else that takes keys has focus, the focused pane's terminal gets it back
  (`focus`). The tab menu relies on it; the review picker is a dialog.
- **`terminal-surface`**: the latest `failed` for a session the grid draws
  is kept (`nativeSurfaceFailure`) and shows a quiet cover in its pane, by
  `reason`: "Waiting for the display to wake…" (`display-asleep`), "Could not
  create the terminal (out of memory) — retrying" (`out-of-memory`), "Could
  not create the terminal — retrying" (`unknown`, and any reason the web does
  not know); `ready`, or the session leaving the grid (parked, closed), clears
  it.
- **Per pane**, a transparent overlay frame (`pane-overlay-frame.tsx`) on the
  pane's rect holds the review picker; the surface and overlay frames move on
  the grid tokens (`styles.css`).
- **File drops** (contract 7): only the grid takes a file drag from Finder;
  the webview has no drag handler, hover preview or `file-drop` highlight any
  more. A `file-drop` event pastes into the session of the tab it names
  (`pasteDroppedPaths`: harness unquoted, shell backslash-escaped), except on a
  spotlight pane or while a modal dialog is open.
- **Theme**: `paneEase`, `paneMoveMs`, `paneZoomMs`, `stateWorking` and
  `stateErrored` are no longer sent (the grid reads `motion` and `danger`).
- **`generation`** (contract 1) is no longer sent: nothing on either side read
  it. The grid no longer decodes it either (an old key is ignored).

Swift, as built (`p2-swift`, 2026-12-02):

- **ABI.** `libRaumTerm.dylib` exports exactly the nine `raum_grid_*`
  functions of contracts 2, 7 and 8; the per-pane `raum_term_*` API is gone.
  The package declares macOS 26 (`minos 26.0`), like the app.
- **Spotlight panes** (new optional pane field `"spotlight": true`, sent on
  every pane of the cross-project spotlight, `orphan:` panes included): the
  header is the active tab's title alone (kind glyph, state, label; the
  plain one-tab look; the tab's `tooltip` as its tooltip, whose first line
  the web makes the project name). Agreed with `p2-frontend`. No other tabs,
  `+`, review, minimize, maximize/restore or close, no tab close, no rename,
  no drag (whatever `draggable` says), and a double-click on header or body
  does nothing. A press anywhere still sends `focus { pane, tab:
  activeTabId }`, and the web focuses the pane in place (the keyboard goes
  to that terminal, no jump to its project); `tab-select`,
  `tab-close`, `tab-new`, `pane-minimize`, `pane-maximize-toggle`,
  `pane-close`, `pane-review`, `pane-reference`, `tab-rename` and the header
  `context-menu` are never sent for it. The body's `context-menu` and `file-drop` are.
- **`raum_grid_perform` action `rename`** (by session id, like the others):
  the tab showing the session, if `renamable` and not in a spotlight pane,
  opens the native in-place label editor. The editor takes the keyboard (a
  `blur` hand-off ends); commit and cancel behave as a double-click rename:
  `tab-rename` on commit, the keyboard back to the pane's terminal. For the
  web tab menu's Rename…, which then needs no web field.
- **Accessibility** (no visual change). Panes are groups named by their
  active tab (else their harness). Tabs are radio buttons in a tab group
  ("Tabs"), named by their label (else the harness), value 1 when active,
  pressable (= select). Header buttons are buttons with a name that is also
  their tooltip: "New tab", "Review this session", "Minimize to dock",
  "Maximize" / "Restore", "Close", and "Close tab" on a tab; pressable. The
  hidden-completion dot ("Completed harness in this pane", also its tooltip)
  and the working dots ("Working") are static text while shown. Dividers
  are splitters ("Resize columns" / "Resize rows", vertical / horizontal),
  value the boundary's position in % of the grid, min 0, max 100; increment
  and decrement send `divider-move` 2 % of the grid away (VoiceOver's
  adjust actions on a focused divider). Dividers do not take the keyboard
  focus themselves (no Tab stop, no arrow keys outside VoiceOver). Hidden
  controls are not elements.
  The Ghostty terminal view itself still has no accessibility (the package
  implements it only for UIKit).
- **A new search's or a wrap's first selection** lands on the matches
  Ghostty has when it fires (~100 ms after the call). If output arrived in
  between, the grid counts again then and reports the index of the match
  Ghostty selected (`search-result`, same query); periodic recounts wait
  until it has fired.
- **A terminal Ghostty will not build** (new event `terminal-surface`).
  Ghostty refuses every new surface while the Mac's displays sleep
  (measured: no active display, `CVDisplayLinkCreateWithActiveCGDisplays`
  returns kCVReturnInvalidArgument, and Ghostty, which makes a display link
  per surface with `window-vsync` on, maps that to `error.OutOfMemory`;
  memory has nothing to do with it). Existing terminals keep working; new
  ones (a spawn, an un-park, a deeper-history rebuild) get no surface until
  the displays wake. `window-vsync` stays on (Ghostty warns that
  out-of-sync rendering can panic macOS 14.4+; turning it off measured no
  CPU difference, and with the wake retry it would gain nothing a person
  can see). The pane then shows nothing. Suggested text by `reason`:
  "Waiting for the display to wake…" (`display-asleep`); "Could not create
  the terminal (out of memory) — retrying" (`out-of-memory`, only ever with
  a display active); "Could not create the terminal — retrying"
  (`unknown`). The grid notices right after it hosted the terminal and sends
  `{ type: "terminal-surface", sessionId, state: "failed", attempt,
  retryInMs, reason, detail }`: `attempt` counts from 1, `retryInMs` is the
  wait before the next try, `reason` is `"out-of-memory"` when Ghostty's own
  log says `OutOfMemory` for that attempt, else `"unknown"`, and `detail` is
  Ghostty's error name or null. While a display is active the waits back
  off: 500, 1000, 2000, 4000, 8000, then 15000 for every further one. When
  no display was active at the failure, `reason` is `"display-asleep"`
  (whatever Ghostty logged), `detail` is null and the log is not read; the
  next try then waits for the displays to wake
  (`NSWorkspace.screensDidWakeNotification`, or a screen change), when every
  refused terminal tries again at once with the short waits after that
  (they apply even if the display comes a moment after the notification),
  and `retryInMs` is 120000: a slow try that only covers a wake nobody
  announces. The system log gets the first attempt, every tenth and any
  change of reason. Ghostty's log lines do not name the surface, but
  surfaces are built one at a time on the main thread, so an attempt takes
  only an error logged between its start and its check (measured: the
  lines Ghostty logs during a build carry dates inside the build's
  `Date()` window). Reading the log
  takes seconds: the failure is sent at once with `detail` null, and the
  same attempt is sent again when the read finds its error.
  Once a surface is built it sends `{ type: "terminal-surface", sessionId,
  state: "ready" }`; the terminal then reports its size and is seeded like
  any new one (output that arrived meanwhile is kept by the session). A
  terminal that goes (parked, closed, grid torn down) stops retrying and
  sends nothing more: the web drops the state when the session stops being
  native, as for search results. The web shows an in-pane message while the
  latest state is `failed` ("Could not create the terminal (out of memory) —
  retrying"). A deeper-history surface Ghostty refuses (contract 8) sends
  nothing: the seed goes into the terminal's current surface, which keeps
  working at its scrollback limit, and the next history request tries
  again.
- **Files from Finder** (supersedes native-features' "the native terminal
  view registers for file URLs"). AppKit picks a drag's destination with
  its own lookup (the frontmost view under the pointer registered for the
  types, AppKit's `_hitTest:dragTypes:`, not `hitTest`; pinned by a test).
  The grid's root view registers for file URLs, so **every file drag inside
  the grid's bounds is the grid's and the webview never receives one
  there** — over headers, gutters, resize handles and see-through bodies too.
  Outside the grid's bounds (sidebar, top row, dock) the webview gets them
  as before. A drop over a shown, non-spotlight pane whose
  active tab has a native terminal goes to that tab: `file-drop { pane,
  tab: activeTabId, paths }` (absolute paths of the file URLs); while the
  files hover it a harness pane wears the file-drop look (shells take drops
  without it). Everywhere else the drag is refused (no-drop cursor, nothing
  sent): gutters, a pane whose active tab has no terminal yet, a
  spotlight pane, and any point under a web overlay (cut-out or veil).
  Panes are hit where they are drawn (frame motion and scale at that
  instant), so a drop during a maximize or reflow goes to the pane under
  the pointer as shown, not to the one whose slot is there afterwards.
  While a native text field in the grid is being edited (a tab rename)
  every file drop over the grid is refused. The rename field edits with its
  own field editor, which is not registered for file URLs or promises and
  refuses any drag that carries them, so a file is never pasted into a
  label (tao supplies no window field editor, so the cell's is used).
  The grid also registers for promised files (`NSFilePromiseReceiver`
  types: Photos, Mail, images from a browser) and always refuses them
  there, so they never reach the webview, which would show a copy cursor
  and drop nothing; a drag that also carries file URLs is a file drag.
  Taking promises would mean choosing where the files live and for how
  long, and waiting for them after the drop.
  Agreed with `p2-frontend`, who deletes the web's own file-drag handling;
  the pane `highlight` value `"file-drop"` is gone (the web no longer sends
  it, the grid reads it as none): the look follows the grid's own hover,
  and the lit pane is raised above the others as before. `review-link` is
  the only `highlight`.
- A missing `RaumTerm_RaumTerm.bundle` (the chrome font) logs an error once
  (`RaumTerm: error: …`) when the font is first needed and not installed
  system-wide; the chrome then uses the system monospaced font.

## Suggested commands in the terminal

The commands an agent's last reply suggested used to be listed on a web card
over its pane. Now each gets a run button right after it in the terminal.
The first press opens the web's menu of where to run it (the agent's `!`,
or a terminal), so a stray click runs nothing. The web keeps the choice for
the agent: then a press runs the command there, and a right-click opens the
menu again.

### Contract 10: run buttons for suggested commands

Snapshot (contract 1), optional and additive:

- Tab: `"commands": [{ "index": 0, "text": "git status", "open": false,
  "run": "Run in a terminal" }]`. These are the commands the tab's agent
  suggested (`lib/suggestedCommands.ts`, `gridCommands`). `text` is the
  command's first nonblank line, which is what the grid looks for. `open`
  (default false) is set while that command's menu is open: the button is
  drawn pressed. `run` (optional) names what a press does once the user
  chose where; absent, a press opens the menu. Only project-view tabs carry
  it; a malformed entry is dropped.

Event (contract 3):

| `type` | Fields | Web does |
| --- | --- | --- |
| `command-press` | `pane`, `tab`, `index`, `menu`, `x`, `y` | `pressCommand`: runs that command where the user chose for the agent (`agent_run_suggested`, the harness's `!`; or `terminal_run_command`, typed at the prompt of the agent's runner shell, split in below the agent's pane in its worktree). Before a choice, for a command the agent's `!` cannot take now, and with `menu` (a right-click), it opens the menu of where to run it instead (`terminal-grid/command-menu.tsx`), its top-left at `x`, `y` (window CSS pixels; the grid sends the button's bottom-left, 4 px down). |

The grid (`SuggestedCommands.swift`, `GridView+Commands.swift`):

- It reads every viewport row of the pane's active terminal and finds each
  command's text (`CommandLocator`). Runs of blanks match runs of blanks. A
  command must stand on its own: a letter, digit or one of `_-/.=` on either
  side is not a match, but a full stop that ends a sentence is. A command may
  wrap onto at most 8 following rows, after their indent. Each command takes
  its newest (lowest) occurrence, but for one after the prompt `raum$`
  (standing on its own, on its row or ending the row before): that is raum
  echoing the command it runs through the agent's `!` (`command_run.rs`,
  `RUN_PROMPT`), and the button stays on the reply. Longer commands are placed first, and a
  shorter one is not found inside text a longer one took.
- The button (`GlyphButton`, glyph `terminal`: `M2 3L5.5 6L2 9` and
  `M7 9.5H10.5`, round caps and joins) sits one cell after the text,
  vertically centred on its row. It is `max(12, min(cell − 2, 20))` pt high
  and 6 pt wider, with corner radius 4. It is moved in from the right edge,
  and none is drawn when its row is cut off. The resting look is the
  scroll-to-bottom button's. With `open` it holds its hover look (`tabActive`
  fill, foreground glyph, 28 % edge). Tooltip: "Run…", or with `run`
  "<run> — right-click to choose where". A right-click (VoiceOver: show
  menu) sends the press with `menu`.
- The buttons are in a click-through layer over the terminal, under the
  scroll-to-bottom button, the mock card and the veils. Only the buttons take
  the pointer, and only on a native body that is not a mock card. While the
  menu is open its backdrop is a veil, so a second press closes the menu.
- A pane looks again when its terminal's viewport moves (coalesced to once
  per run-loop turn), on every snapshot and drag change, and every 300 ms
  while a drawn pane has commands: a harness redraws in place without
  scrolling. There are no buttons in spotlight panes, on mock cards, or while
  a terminal is being seeded.

## Deferred, with the reason

- **Backend owns layout state.** The Rust layout model exists and matches the
  TypeScript exactly, but making the backend the owner means turning ~70
  synchronous, tested store operations into IPC round trips. That is all risk
  and no visible gain while the web UI is still the only thing that mutates
  layout. It becomes necessary when a second UI needs to mutate it — that is,
  when the sidebar or top bar go native — and should be done then.

## Later waves

Everything remaining is in waves 5 and 6 above.
