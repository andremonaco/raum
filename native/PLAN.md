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
  "generation": 42,                 // increases by 1 per snapshot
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
    "dividerIdle": "#…",            // divider grip at rest (`accent` = hover/drag)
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
  alpha; `danger` → `stateErrored`; `dividerIdle` → `headerTextMuted`;
  `headerDimOpacity` → 0.62. `paneSheen` is accepted and unused (the web's
  chrome and surface frames paint no fill; the body is flat `pane`).
- `pane` is the body fill behind a native terminal, `borderFocused` the inner
  1 px ring of the focused pane, `tabHover` the hovered inactive tab, `accent`
  the divider hover filament, `stateWaiting` / `stateCompleted` the tab tints
  and the unread ring. `chromeFontSize` is the tab label size (web: 10).
- The grid does not paint `canvas`; the web canvas shows through the gutters.
- Color strings may also be `#rgb[a]`, `#rrggbbaa`, `rgb[a]()`,
  `color(srgb …)`, `oklch()`, `oklab()` or `transparent`; an unparsable color
  falls back like a missing one.
- A tab's `unread` is true while its completed or errored turn is
  unacknowledged (green tab tint, pane ring, hidden-completion dot).
- `generation` is informational; snapshots apply in arrival order.

Clarifications (grid-bridge):

- `bounds` is the grid root's padding box (`[data-dnd-root]` minus its
  `gap / 2` border), so the outer gutter is `gap` like between panes.
- `headerHeight` is the distance from the frame's top edge to the body's top
  edge (the frame's 1 px border plus the web header's height).
- The frontend sends every color as opaque `#rrggbb`, translucent web tokens
  already composited over what they sit on (e.g. `tabActive` = `--selected`
  over `header`, `borderFocused` = the 26 % ring over `border`).
- Divider `id` is an opaque string. Divider `rect` is the 6 px web hit area
  converted to layout units for the current `bounds`.
- Panes that are hidden but alive (other project, minimized, parked) are in the
  snapshot with `visible: false`, so their terminals keep their state. In the
  cross-project view the visible panes are the spotlighted sessions at their
  spotlight rects; a session without a layout pane appears as a one-tab pane
  with id `orphan:<sessionId>`.

## Contract 2: C ABI (Rust → Swift), added to `libRaumTerm.dylib`

```c
// Create the grid for `window` (an NSWindow*). One grid per window.
void raum_grid_create(void *window, RaumGridEventCallback event);
// Replace the grid's state. `json` is contract 1, NUL-terminated UTF-8.
void raum_grid_apply(const char *json);
// Output bytes for a native-body session. Any thread.
void raum_grid_feed(const char *session_id, const uint8_t *bytes, intptr_t len);
// Web overlays over the whole grid (same meaning as today's per-pane call),
// in CSS pixels from the top-left of `bounds`.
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

`pane-drop` and `tab-detach` no longer carry `zone: "center"`.

Snapshot (contract 1), optional and additive:

- Top level: `"drag": { "source": "<pane id>" }` — a drag preview is showing.
  Every pane's `rect` is then its place in the *previewed* layout, including
  the source pane's own landing rect.
- Pane: `"reviewable": true` — show the review button in this pane's header.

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
- `pane-review` `tab` is the pane's active tab (null when it has none).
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

### Contract 6: additions for wave 4

Decided by the two agents as they go and recorded here (snapshot fields for
the new design's tokens and metrics, a per-pane `entering` flag if the
pane-enter motion needs one, and anything else). Additive and optional, as
before.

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

### L — Text features from the backend (`native-text`)

Owns `frontend/src/lib/scrollbackSearch.ts`, `frontend/src/lib/terminalSnippet.ts`,
their tests, and any new helper file beside them.

Cross-pane search and notification snippets read xterm buffers, so they see
nothing from a natively drawn session. For those sessions, read the text from
the backend instead (`terminal_capture_text` and the history capture), with
the same results shape, so search and snippets cover every pane again.
`isNativeBodySession` from `nativeGrid.ts` (read-only) says which sessions
are native.

## Wave 6 (after waves 4 and 5): what needs Swift, then shells

Collected here because wave 4 owns the Swift package right now.

- Find in a native terminal (Ghostty search behind the web find bar).
- Per-harness keys in native terminals: Shift+Enter (`CSI 13;2u` for Codex,
  `ESC CR` for Claude Code and OpenCode), image paste (Cmd+V with an image
  sends Ctrl+V), file drop into a pane.
- Then: shell panes drawn natively (uses K's seeding and snapshots), which
  removes the last web terminal from the grid.
- Then: delete the web grid's chrome and the per-pane web terminal code that
  nothing reaches any more.

## Deferred, with the reason

- **Backend owns layout state.** The Rust layout model exists and matches the
  TypeScript exactly, but making the backend the owner means turning ~70
  synchronous, tested store operations into IPC round trips. That is all risk
  and no visible gain while the web UI is still the only thing that mutates
  layout. It becomes necessary when a second UI needs to mutate it — that is,
  when the sidebar or top bar go native — and should be done then.

## Later waves

Everything remaining is in waves 5 and 6 above.
