import { createComponent, createEffect, createRoot, createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => undefined),
}));

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { fireEvent, render } from "@solidjs/testing-library";
import { PaneFindOverlay } from "../components/terminal-grid/pane-find-overlay";
import {
  clearReviewPicker,
  pendingReviewPicker,
} from "../components/terminal-grid/review-picker-store";
import { startReview } from "../components/terminal-grid/review-spawn";
import { __resetTabMenuForTests, tabMenu } from "../components/terminal-grid/tab-menu-store";
import {
  LAYOUT_UNIT,
  __resetRuntimeLayoutForTests,
  canUndoLayout,
  focusedPaneId,
  maximizedPaneId,
  runtimeLayoutStore,
  setFocusedPaneId,
  setRuntimeLayout,
  toggleMaximize,
  type CellTab,
  type RuntimeCell,
} from "../stores/runtimeLayoutStore";
import {
  __resetTerminalStoreForTests,
  lastOutputBySession,
  upsertTerminal,
} from "../stores/terminalStore";
import {
  __resetBroadcastStoreForTests,
  setBroadcastActive,
  setBroadcastMembers,
  setBroadcastScope,
} from "./broadcastStore";
import { leaf, split } from "./layoutTree";
import {
  __resetSuggestedCommandsForTests,
  closeCommandMenu,
  commandMenu,
  runSuggested,
  setSuggestion,
} from "./suggestedCommands";
import {
  DROP_WAIT_MS,
  FALLBACK_MOTION,
  FALLBACK_THEME,
  FULL_RECT,
  GRID_TOKENS,
  formatBoxShadow,
  buildGridSnapshot,
  currentTerminalAppearance,
  collectGridPanes,
  createGridDragHandler,
  decideAnimate,
  detachTab,
  dividerKey,
  dragHoverPreview,
  dropPane,
  gridDividers,
  gridDrag,
  layoutMotion,
  motionKey,
  moveTab,
  moveTabToPane,
  over,
  cornerRadii,
  findGridOverlays,
  paintColor,
  parseBoxShadow,
  parseCssColor,
  parseCubicBezier,
  parseTimeMs,
  readGridMotion,
  readGridStyle,
  readGridTheme,
  resolveCssColor,
  splitCssList,
  stripTerminalReplies,
  tabTooltip,
  terminalAppearance,
  toHex,
  useNativeGrid,
  NATIVE_PANE_CONTEXT_MENU_EVENT,
  SEARCH_JUMP_CLEAR_MS,
  SEARCH_JUMP_RETRY_MS,
  SEARCH_JUMP_SEED_MS,
  SEARCH_JUMP_WAIT_MS,
  landOnNativeMatch,
  nativeGridActive,
  nativeGridPerform,
  nativeGridSearch,
  nativeScrolledUp,
  nativeSearchResult,
  nativeSurfaceFailure,
  setSessionParked,
  type NativePaneContextMenuDetail,
  type CollectGridPanesArgs,
  type GridPaneInput,
  type GridSnapshotInput,
  type GridSnapshot,
  type GridTab,
} from "./nativeGrid";
import {
  EXTERNAL_PREVIEW_TIMEOUT_MS,
  ROOT_TARGET,
  clearExternalDragPreview,
  externalDragPreview,
  previewLayout,
  setExternalDragPreview,
} from "./paneDnD";
import { createPaneEnterTracker } from "./paneMotion";
import { installToastPressElsewhere } from "./toastPress";
import { toast } from "solid-sonner";
import { TERMINAL_LINE_HEIGHT } from "./terminalFont";
import type { TerminalSurfaceDescriptor } from "./terminalSurfaceProjection";
import stylesCss from "../styles.css?raw";

const BOUNDS = { x: 320, y: 76, width: 2000, height: 1000 };

function tab(id: string, extra: Partial<GridTab> = {}): GridTab {
  return {
    id,
    sessionId: `raum-${id}`,
    label: id,
    state: "idle",
    unread: false,
    nativeBody: true,
    ...extra,
  };
}

function pane(id: string, extra: Partial<GridPaneInput> = {}): GridPaneInput {
  return {
    id,
    rect: { x: 0, y: 0, w: 5000, h: 10000 },
    kind: "claude-code",
    visible: true,
    activeTabId: `${id}-t1`,
    tabs: [tab(`${id}-t1`)],
    ...extra,
  };
}

function input(extra: Partial<GridSnapshotInput> = {}): GridSnapshotInput {
  return {
    bounds: BOUNDS,
    gap: 6,
    maximized: null,
    focused: null,
    animate: null,
    panes: [],
    dividers: [],
    theme: FALLBACK_THEME,
    ...extra,
  };
}

describe("buildGridSnapshot", () => {
  it("passes plain inputs through in contract-1 shape", () => {
    const snapshot = buildGridSnapshot(
      input({
        panes: [pane("a"), pane("b", { rect: { x: 5000, y: 0, w: 5000, h: 10000 } })],
        focused: "b",
        animate: { durationMs: 160, easing: [0.2, 0.9, 0.25, 1] },
      }),
    );
    expect(snapshot).toMatchObject({
      bounds: BOUNDS,
      gap: 6,
      maximized: null,
      focused: "b",
      animate: { durationMs: 160, easing: [0.2, 0.9, 0.25, 1] },
      dropTargets: false,
    });
    expect(snapshot.panes.map((p) => [p.id, p.rect, p.visible, p.activeTabId])).toEqual([
      ["a", { x: 0, y: 0, w: 5000, h: 10000 }, true, "a-t1"],
      ["b", { x: 5000, y: 0, w: 5000, h: 10000 }, true, "b-t1"],
    ]);
    expect(snapshot.panes[0].draggable).toBe(false);
    expect("highlight" in snapshot.panes[0]).toBe(false);
    expect(snapshot.panes[0].tabs[0]).toEqual({
      id: "a-t1",
      sessionId: "raum-a-t1",
      label: "a-t1",
      state: "idle",
      unread: false,
      nativeBody: true,
      renamable: false,
    });
    expect(snapshot.theme).toBe(FALLBACK_THEME);
  });

  it("carries the contract-4 interaction fields", () => {
    const snapshot = buildGridSnapshot(
      input({
        dropTargets: true,
        panes: [
          pane("a", {
            draggable: true,
            highlight: "review-link",
            tabs: [tab("a-t1", { renamable: true, tooltip: "FIX\nthe build" })],
          }),
          pane("b", {
            rect: { x: 5000, y: 0, w: 5000, h: 10000 },
            highlight: null,
            tabs: [tab("b-t1", { tooltip: "" })],
          }),
        ],
      }),
    );
    expect(snapshot.dropTargets).toBe(true);
    expect(snapshot.panes[0]).toMatchObject({ draggable: true, highlight: "review-link" });
    expect(snapshot.panes[0].tabs[0]).toMatchObject({ renamable: true, tooltip: "FIX\nthe build" });
    expect(snapshot.panes[1].draggable).toBe(false);
    expect("highlight" in snapshot.panes[1]).toBe(false);
    // No text, no tooltip key.
    expect("tooltip" in snapshot.panes[1].tabs[0]).toBe(false);
  });

  it("marks reviewable panes, and only those", () => {
    const snapshot = buildGridSnapshot(
      input({
        panes: [
          pane("a", { reviewable: true }),
          pane("b", { rect: { x: 5000, y: 0, w: 5000, h: 10000 }, reviewable: false }),
        ],
      }),
    );
    expect(snapshot.panes[0].reviewable).toBe(true);
    expect("reviewable" in snapshot.panes[1]).toBe(false);
  });

  it("marks a shown pane that is entering, and no other (contract 6)", () => {
    const snapshot = buildGridSnapshot(
      input({
        panes: [
          pane("a", { entering: true }),
          pane("b", { rect: { x: 5000, y: 0, w: 5000, h: 10000 }, entering: false }),
          pane("c", { visible: false, entering: true }),
        ],
      }),
    );
    expect(snapshot.panes[0].entering).toBe(true);
    expect("entering" in snapshot.panes[1]).toBe(false);
    expect("entering" in snapshot.panes[2]).toBe(false);
  });

  it("names the dragged pane while a preview shows it", () => {
    const panes = [pane("a"), pane("b", { visible: false })];
    expect(buildGridSnapshot(input({ panes, drag: { source: "a" } })).drag).toEqual({
      source: "a",
    });
    expect(
      buildGridSnapshot(
        input({ panes, drag: { source: "a", landing: { x: 0, y: 0, w: 3333.333333, h: 10000 } } }),
      ).drag,
    ).toEqual({ source: "a", landing: { x: 0, y: 0, w: 3333.33, h: 10000 } });
    // No preview, or one whose pane is not shown: no `drag` key at all.
    expect("drag" in buildGridSnapshot(input({ panes, drag: null }))).toBe(false);
    expect("drag" in buildGridSnapshot(input({ panes, drag: { source: "b" } }))).toBe(false);
  });

  it("highlights only a pane that is shown", () => {
    const snapshot = buildGridSnapshot(
      input({ panes: [pane("a", { visible: false, highlight: "review-link" })] }),
    );
    expect("highlight" in snapshot.panes[0]).toBe(false);
  });

  it("sends a parked tab without a native body", () => {
    const snapshot = buildGridSnapshot(
      input({ panes: [pane("a", { tabs: [tab("a-t1", { nativeBody: false })] })] }),
    );
    expect(snapshot.panes[0].tabs[0]).toMatchObject({ sessionId: "raum-a-t1", nativeBody: false });
  });

  it("keeps a pane without geometry as a hidden full-rect placeholder", () => {
    const snapshot = buildGridSnapshot(
      input({ panes: [pane("a", { rect: null, visible: true })] }),
    );
    expect(snapshot.panes[0].rect).toEqual(FULL_RECT);
    expect(snapshot.panes[0].visible).toBe(false);
  });

  it("falls back to the first tab when the active tab is not in the pane", () => {
    const snapshot = buildGridSnapshot(
      input({ panes: [pane("a", { activeTabId: "gone", tabs: [tab("x"), tab("y")] })] }),
    );
    expect(snapshot.panes[0].activeTabId).toBe("x");
  });

  it("never gives a tab without a session a native body", () => {
    const snapshot = buildGridSnapshot(
      input({ panes: [pane("a", { tabs: [tab("a-t1", { sessionId: null, nativeBody: true })] })] }),
    );
    expect(snapshot.panes[0].tabs[0]).toMatchObject({ sessionId: null, nativeBody: false });
  });

  it("drops panes with no tabs", () => {
    const snapshot = buildGridSnapshot(input({ panes: [pane("a", { tabs: [] }), pane("b")] }));
    expect(snapshot.panes.map((p) => p.id)).toEqual(["b"]);
  });

  it("only names visible panes as maximized or focused", () => {
    const panes = [pane("a"), pane("b", { visible: false })];
    expect(buildGridSnapshot(input({ panes, maximized: "b", focused: "b" }))).toMatchObject({
      maximized: null,
      focused: null,
    });
    expect(buildGridSnapshot(input({ panes, maximized: "zz", focused: "zz" }))).toMatchObject({
      maximized: null,
      focused: null,
    });
    expect(buildGridSnapshot(input({ panes, maximized: "a", focused: "a" }))).toMatchObject({
      maximized: "a",
      focused: "a",
    });
  });

  it("has no dividers while a pane is maximized", () => {
    const { dividers } = gridDividers(split("row", [leaf("a"), leaf("b")]), BOUNDS);
    const panes = [pane("a"), pane("b", { rect: { x: 5000, y: 0, w: 5000, h: 10000 } })];
    expect(buildGridSnapshot(input({ panes, dividers })).dividers).toHaveLength(1);
    expect(buildGridSnapshot(input({ panes, dividers, maximized: "a" })).dividers).toEqual([]);
  });

  it("rounds geometry to hundredths", () => {
    const snapshot = buildGridSnapshot(
      input({
        bounds: { x: 1.23456, y: 2.3456, width: 100.005, height: 50.0049 },
        panes: [pane("a", { rect: { x: 3333.33333, y: 0, w: 3333.336666, h: 10000 } })],
      }),
    );
    expect(snapshot.bounds).toEqual({ x: 1.23, y: 2.35, width: 100.01, height: 50 });
    expect(snapshot.panes[0].rect).toEqual({ x: 3333.33, y: 0, w: 3333.34, h: 10000 });
  });
});

function surface(
  key: string,
  extra: Partial<TerminalSurfaceDescriptor> = {},
): TerminalSurfaceDescriptor {
  return {
    key,
    source: "layout",
    kind: "claude-code",
    sessionId: `raum-${key}`,
    cellId: "cell-1",
    tabId: key,
    rect: { id: "cell-1", x: 0, y: 0, w: 10000, h: 10000 },
    visible: true,
    maximized: false,
    ...extra,
  };
}

function collectArgs(extra: Partial<CollectGridPanesArgs> = {}): CollectGridPanesArgs {
  return {
    surfaces: [],
    panes: {},
    crossProject: false,
    lastRects: new Map(),
    tabLabel: (t) => t.label ?? t.autoLabel ?? "",
    orphanLabel: (sessionId) => `orphan ${sessionId}`,
    sessionStatus: () => ({ state: "idle", unread: false }),
    ...extra,
  };
}

describe("collectGridPanes", () => {
  it("groups a pane's tab surfaces into one pane with every layout tab", () => {
    const panes = collectGridPanes(
      collectArgs({
        surfaces: [
          surface("t1"),
          surface("t2", { visible: false, rect: null, sessionId: "raum-t2" }),
        ],
        panes: {
          "cell-1": {
            id: "cell-1",
            kind: "claude-code",
            activeTabId: "t1",
            tabs: [
              { id: "t1", sessionId: "raum-t1", label: "Fix the build" },
              { id: "t2", sessionId: "raum-t2", autoLabel: "auto" },
              { id: "t3" },
            ],
          },
        },
        sessionStatus: (sessionId) =>
          sessionId === "raum-t2"
            ? { state: "completed", unread: true }
            : { state: "working", unread: false },
      }),
    );
    expect(panes).toEqual([
      {
        id: "cell-1",
        rect: { x: 0, y: 0, w: 10000, h: 10000 },
        kind: "claude-code",
        visible: true,
        activeTabId: "t1",
        draggable: true,
        highlight: null,
        reviewable: true,
        entering: false,
        tabs: [
          {
            id: "t1",
            sessionId: "raum-t1",
            label: "Fix the build",
            state: "working",
            unread: false,
            nativeBody: true,
            renamable: true,
            tooltip: "FIX THE BUILD",
          },
          {
            id: "t2",
            sessionId: "raum-t2",
            label: "auto",
            state: "completed",
            unread: true,
            nativeBody: true,
            renamable: true,
            tooltip: "AUTO",
          },
          {
            id: "t3",
            sessionId: null,
            label: "",
            state: "idle",
            unread: false,
            nativeBody: false,
            renamable: true,
          },
        ],
      },
    ]);
  });

  it("releases the native body of a parked session only", () => {
    const panes = collectGridPanes(
      collectArgs({
        surfaces: [surface("t1"), surface("t2", { cellId: "cell-2" })],
        parked: (sessionId) => sessionId === "raum-t2",
      }),
    );
    expect(panes.map((p) => [p.id, p.tabs[0].nativeBody])).toEqual([
      ["cell-1", true],
      ["cell-2", false],
    ]);
  });

  it("puts the last prompt under the label in the tooltip", () => {
    const panes = collectGridPanes(
      collectArgs({
        surfaces: [surface("t1")],
        panes: {
          "cell-1": {
            id: "cell-1",
            kind: "claude-code",
            activeTabId: "t1",
            tabs: [{ id: "t1", sessionId: "raum-t1", label: "Fix the build" }],
          },
        },
        lastPrompt: (sessionId) => (sessionId === "raum-t1" ? "make CI green" : undefined),
      }),
    );
    expect(panes[0].tabs[0].tooltip).toBe("FIX THE BUILD\nmake CI green");
  });

  it("does not drag or rename in the cross-project spotlight", () => {
    const layoutPanes = {
      "cell-1": {
        id: "cell-1",
        kind: "claude-code",
        activeTabId: "t1",
        tabs: [{ id: "t1", sessionId: "raum-t1" }],
      },
    };
    const project = collectGridPanes(
      collectArgs({ surfaces: [surface("t1")], panes: layoutPanes }),
    );
    expect(project[0]).toMatchObject({ draggable: true, tabs: [{ renamable: true }] });
    const spotlight = collectGridPanes(
      collectArgs({ surfaces: [surface("t1")], panes: layoutPanes, crossProject: true }),
    );
    expect(spotlight[0]).toMatchObject({ draggable: false, tabs: [{ renamable: false }] });
  });

  it("highlights a review link in the project view only", () => {
    const args = collectArgs({
      surfaces: [surface("t1")],
      panes: {
        "cell-1": {
          id: "cell-1",
          kind: "claude-code",
          activeTabId: "t1",
          tabs: [{ id: "t1", sessionId: "raum-t1" }],
        },
      },
      reviewLinked: (sessionId) => sessionId === "raum-t1",
    });
    expect(collectGridPanes(args)[0].highlight).toBe("review-link");
    expect(collectGridPanes({ ...args, crossProject: true })[0].highlight).toBeNull();
  });

  it("makes a layout agent pane reviewable once its active tab has a session", () => {
    const layoutPanes = {
      "cell-1": {
        id: "cell-1",
        kind: "claude-code",
        activeTabId: "t1",
        tabs: [{ id: "t1", sessionId: "raum-t1" }, { id: "t2" }],
      },
      "cell-s": {
        id: "cell-s",
        kind: "shell",
        activeTabId: "s1",
        tabs: [{ id: "s1", sessionId: "raum-s1" }],
      },
    };
    const surfaces = [surface("t1"), surface("s1", { cellId: "cell-s", kind: "shell" })];
    const reviewable = (extra: Partial<CollectGridPanesArgs> = {}) =>
      collectGridPanes(collectArgs({ surfaces, panes: layoutPanes, ...extra })).map((p) => [
        p.cellId ?? p.id,
        p.reviewable,
      ]);
    expect(reviewable()).toEqual([
      ["cell-1", true],
      ["cell-s", false],
    ]);
    // Not in the cross-project spotlight.
    expect(reviewable({ crossProject: true })).toEqual([
      ["cell-1", false],
      ["cell-s", false],
    ]);
    // Not before the active tab has spawned.
    const fresh = { ...layoutPanes, "cell-1": { ...layoutPanes["cell-1"], activeTabId: "t2" } };
    expect(reviewable({ panes: fresh })[0]).toEqual(["cell-1", false]);
  });

  it("marks the layout panes playing their entrance", () => {
    const surfaces = [
      surface("t1"),
      surface("t2", { cellId: "cell-2" }),
      // A spotlight orphan has no layout pane, so never an entrance.
      surface("raum-x", { cellId: undefined, tabId: undefined }),
    ];
    const entering = (set?: ReadonlySet<string>) =>
      collectGridPanes(collectArgs({ surfaces, entering: set })).map((p) => [p.id, p.entering]);
    expect(entering(new Set(["cell-2", "raum-x"]))).toEqual([
      ["cell-1", false],
      ["cell-2", true],
      ["raum-x", false],
    ]);
    expect(entering()).toEqual([
      ["cell-1", false],
      ["cell-2", false],
      ["raum-x", false],
    ]);
  });

  it("keeps hidden panes with their last shown rect so their terminals survive", () => {
    const panes = collectGridPanes(
      collectArgs({
        surfaces: [surface("t1", { cellId: "cell-9", visible: false, rect: null })],
        lastRects: new Map([["cell-9", { x: 5000, y: 0, w: 5000, h: 5000 }]]),
      }),
    );
    expect(panes).toHaveLength(1);
    expect(panes[0]).toMatchObject({
      id: "cell-9",
      visible: false,
      rect: { x: 5000, y: 0, w: 5000, h: 5000 },
    });
  });

  it("draws a shell's body natively under the same rules as an agent's (contract 7)", () => {
    const layoutPanes = {
      "cell-s": {
        id: "cell-s",
        kind: "shell",
        activeTabId: "s1",
        tabs: [
          { id: "s1", sessionId: "raum-s1" },
          { id: "s2", sessionId: "raum-s2" },
          { id: "s3" },
        ],
      },
    };
    const surfaces = [
      surface("s1", { cellId: "cell-s", kind: "shell" }),
      surface("s2", { cellId: "cell-s", kind: "shell", visible: false, rect: null }),
      surface("s3", { cellId: "cell-s", kind: "shell", sessionId: undefined }),
    ];
    const bodies = (extra: Partial<CollectGridPanesArgs> = {}) =>
      collectGridPanes(collectArgs({ surfaces, panes: layoutPanes, ...extra }))
        .flatMap((pane) => pane.tabs.map((tab) => [tab.id, tab.nativeBody]))
        .sort(([a], [b]) => String(a).localeCompare(String(b)));
    // Live sessions are native bodies, hidden tabs included; a tab that has
    // not spawned yet stays a web body.
    expect(bodies()).toEqual([
      ["s1", true],
      ["s2", true],
      ["s3", false],
    ]);
    // Parked: released like an agent's.
    expect(bodies({ parked: (sessionId) => sessionId === "raum-s1" })).toEqual([
      ["s1", false],
      ["s2", true],
      ["s3", false],
    ]);
    // The cross-project spotlight draws it natively too.
    expect(bodies({ crossProject: true })).toEqual([
      ["s1", true],
      ["s2", true],
      ["s3", false],
    ]);
    // Shells get no review button.
    const shell = collectGridPanes(collectArgs({ surfaces, panes: layoutPanes }))[0];
    expect(shell.reviewable).toBe(false);
  });

  it("names a shell's session as a native body in the snapshot it goes out in", () => {
    const panes = collectGridPanes(
      collectArgs({
        surfaces: [
          surface("t1"),
          surface("s1", { cellId: "cell-s", kind: "shell", sessionId: "raum-s1" }),
        ],
      }),
    );
    const snapshot = buildGridSnapshot(input({ panes }));
    const native = snapshot.panes.flatMap((p) =>
      p.tabs.filter((t) => t.nativeBody).map((t) => [p.kind, t.sessionId]),
    );
    expect(native).toEqual([
      ["claude-code", "raum-t1"],
      ["shell", "raum-s1"],
    ]);
  });

  it("uses the layout pane's kind and skips empty panes", () => {
    const panes = collectGridPanes(
      collectArgs({
        surfaces: [surface("t1"), surface("e1", { cellId: "cell-e" })],
        panes: {
          "cell-1": { id: "cell-1", kind: "codex", activeTabId: "t1", tabs: [{ id: "t1" }] },
          "cell-e": { id: "cell-e", kind: "empty", activeTabId: "e1", tabs: [{ id: "e1" }] },
        },
      }),
    );
    expect(panes.map((p) => [p.id, p.kind])).toEqual([["cell-1", "codex"]]);
  });

  it("publishes both matching tabs as independent spotlight panes", () => {
    const panes = collectGridPanes(
      collectArgs({
        crossProject: true,
        surfaces: [
          surface("t1", { rect: { id: "x", x: 0, y: 0, w: 5000, h: 10000 } }),
          surface("t2", { rect: { id: "y", x: 5000, y: 0, w: 5000, h: 10000 } }),
          surface("t3", { visible: false, rect: null }),
        ],
        panes: {
          "cell-1": {
            id: "cell-1",
            kind: "claude-code",
            activeTabId: "t3",
            tabs: [
              { id: "t1", sessionId: "raum-t1" },
              { id: "t2", sessionId: "raum-t2" },
              { id: "t3", sessionId: "raum-t3" },
            ],
          },
        },
      }),
    );
    expect(panes).toMatchObject([
      {
        id: "spotlight:raum-t1",
        cellId: "cell-1",
        visible: true,
        activeTabId: "t1",
        rect: { x: 0, y: 0, w: 5000, h: 10000 },
        tabs: [{ sessionId: "raum-t1" }],
      },
      {
        id: "spotlight:raum-t2",
        cellId: "cell-1",
        visible: true,
        activeTabId: "t2",
        rect: { x: 5000, y: 0, w: 5000, h: 10000 },
        tabs: [{ sessionId: "raum-t2" }],
      },
      { id: "cell-1", visible: false, activeTabId: "t3", tabs: [{ sessionId: "raum-t3" }] },
    ]);
  });

  it("turns a spotlighted session without a layout pane into a one-tab orphan pane", () => {
    const panes = collectGridPanes(
      collectArgs({
        crossProject: true,
        surfaces: [
          surface("orphan:raum-z", {
            source: "orphan",
            kind: "opencode",
            sessionId: "raum-z",
            cellId: undefined,
            tabId: undefined,
          }),
        ],
      }),
    );
    expect(panes).toEqual([
      {
        id: "orphan:raum-z",
        rect: { x: 0, y: 0, w: 10000, h: 10000 },
        kind: "opencode",
        visible: true,
        activeTabId: "orphan:raum-z",
        draggable: false,
        highlight: null,
        reviewable: false,
        entering: false,
        spotlight: true,
        tabs: [
          {
            id: "orphan:raum-z",
            sessionId: "raum-z",
            label: "orphan raum-z",
            state: "idle",
            unread: false,
            nativeBody: true,
            renamable: false,
            tooltip: "ORPHAN RAUM-Z",
          },
        ],
      },
    ]);
  });

  it("projects only the active harness session's usage and doppel attribution", () => {
    const usage = {
      context: { percent: 90, tooltip: "Context window: 90% used", warning: true },
      consumption: { tooltip: "Session usage: 12k tokens" },
    };
    const args = collectArgs({
      surfaces: [surface("t1", { visible: false }), surface("t2")],
      panes: {
        "cell-1": {
          id: "cell-1",
          kind: "codex",
          activeTabId: "t2",
          tabs: [
            { id: "t1", sessionId: "raum-t1" },
            { id: "t2", sessionId: "raum-t2" },
          ],
        },
      },
      doppelAttribution: (sessionId) => `Started by doppel for: ${sessionId}`,
      sessionUsage: (sessionId) => (sessionId === "raum-t2" ? usage : undefined),
    });
    const snapshot = (overrides: Partial<CollectGridPanesArgs> = {}) =>
      buildGridSnapshot(input({ panes: collectGridPanes({ ...args, ...overrides }) }));

    expect(snapshot().panes[0]).toMatchObject({
      activeTabId: "t2",
      doppelAttribution: "Started by doppel for: raum-t2",
      usage,
    });
    expect(snapshot({ crossProject: true }).panes[0].usage).toBeUndefined();
    expect(snapshot({ crossProject: true }).panes[0].doppelAttribution).toBeUndefined();
    const hidden = args.surfaces.map((surface) => ({ ...surface, visible: false, rect: null }));
    expect(snapshot({ surfaces: hidden }).panes[0].usage).toBeUndefined();
  });

  it("marks the spotlight's panes read-only, their tooltips naming the project", () => {
    const args = collectArgs({
      surfaces: [surface("t1", { projectSlug: "beta" })],
      projectName: (slug) => (slug === "beta" ? "Beta" : undefined),
    });
    const [inProject] = collectGridPanes(args);
    expect(inProject.spotlight).toBeUndefined();
    expect(inProject.tabs[0].tooltip).not.toContain("Beta");

    const [spotlit] = collectGridPanes({ ...args, crossProject: true });
    expect(spotlit.spotlight).toBe(true);
    expect(spotlit.draggable).toBe(false);
    expect(spotlit.tabs[0].renamable).toBe(false);
    expect(spotlit.tabs[0].tooltip?.split("\n")[0]).toBe("Beta");
    const snapshot = buildGridSnapshot(input({ panes: [spotlit] }));
    expect(snapshot.panes[0].spotlight).toBe(true);
    expect("spotlight" in buildGridSnapshot(input({ panes: [inProject] })).panes[0]).toBe(false);
  });

  it("sends a tab's suggested commands, but not in the spotlight", () => {
    const commands = [
      { index: 0, text: "make" },
      { index: 1, text: "rm -rf build", open: true },
    ];
    const args = collectArgs({
      surfaces: [
        surface("t1"),
        surface("t2", { visible: false, rect: null, sessionId: "raum-t2" }),
      ],
      panes: {
        "cell-1": {
          id: "cell-1",
          kind: "claude-code",
          activeTabId: "t1",
          tabs: [
            { id: "t1", sessionId: "raum-t1" },
            { id: "t2", sessionId: "raum-t2" },
          ],
        },
      },
      suggestedCommands: (sessionId) => (sessionId === "raum-t1" ? commands : []),
    });
    const [pane] = buildGridSnapshot(input({ panes: collectGridPanes(args) })).panes;
    expect(pane.tabs[0].commands).toEqual(commands);
    // None: no key.
    expect("commands" in pane.tabs[1]).toBe(false);

    const [spotlit] = collectGridPanes({ ...args, crossProject: true });
    expect(spotlit.tabs.every((tab) => tab.commands === undefined)).toBe(true);
  });
});

describe("tabTooltip", () => {
  it("is the label over the prompt, like the web tooltip", () => {
    expect(tabTooltip("Fix the build", "make CI green\nand ship")).toBe(
      "FIX THE BUILD\nmake CI green\nand ship",
    );
    expect(tabTooltip("Fix the build", undefined)).toBe("FIX THE BUILD");
    expect(tabTooltip("", "make CI green")).toBe("make CI green");
    expect(tabTooltip("  ", "  ")).toBeUndefined();
  });
});

// ---- events (contract 4), against the real layout store --------------------

function layoutCell(
  id: string,
  rect: { x: number; y: number; w: number; h: number },
  tabs: CellTab[],
  kind: RuntimeCell["kind"] = "claude-code",
): RuntimeCell {
  return { id, kind, ...rect, tabs, activeTabId: tabs[0].id };
}

const LEFT = { x: 0, y: 0, w: LAYOUT_UNIT / 2, h: LAYOUT_UNIT };
const RIGHT = { x: LAYOUT_UNIT / 2, y: 0, w: LAYOUT_UNIT / 2, h: LAYOUT_UNIT };

function cellRect(id: string): { x: number; y: number; w: number; h: number } | undefined {
  const cell = runtimeLayoutStore.cells.find((c) => c.id === id);
  return cell && { x: cell.x, y: cell.y, w: cell.w, h: cell.h };
}

function paneOfTab(tabId: string): string | undefined {
  return runtimeLayoutStore.cells.find((c) => c.tabs.some((t) => t.id === tabId))?.id;
}

describe("grid drag events", () => {
  beforeEach(() => {
    __resetRuntimeLayoutForTests();
    setRuntimeLayout([
      layoutCell("a", LEFT, [
        { id: "a1", sessionId: "raum-a1", label: "first" },
        { id: "a2", sessionId: "raum-a2" },
      ]),
      layoutCell("b", RIGHT, [{ id: "b1", sessionId: "raum-b1" }]),
    ]);
  });

  it("moves a pane dropped on another pane's edge next to it, undoably", () => {
    expect(canUndoLayout()).toBe(false);
    dropPane("a", "b", "bottom");
    expect(cellRect("b")).toEqual({ x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT / 2 });
    expect(cellRect("a")).toEqual({ x: 0, y: LAYOUT_UNIT / 2, w: LAYOUT_UNIT, h: LAYOUT_UNIT / 2 });
    expect(canUndoLayout()).toBe(true);
  });

  it("wraps the layout with a pane dropped on a grid edge", () => {
    dropPane("b", null, "top");
    expect(cellRect("b")).toMatchObject({ x: 0, y: 0, w: LAYOUT_UNIT });
    expect(cellRect("a")?.y).toBeGreaterThan(0);
    expect(canUndoLayout()).toBe(true);
  });

  it("ignores a drop on the pane itself", () => {
    dropPane("a", "a", "left");
    expect(cellRect("a")).toEqual(LEFT);
    expect(canUndoLayout()).toBe(false);
  });

  it("detaches a tab into its own pane and lands it like a pane drop", () => {
    detachTab("a2", "a", "b", "bottom");
    const detached = paneOfTab("a2");
    expect(detached).toBeDefined();
    expect(detached).not.toBe("a");
    expect(runtimeLayoutStore.panes.a.tabs.map((t) => t.id)).toEqual(["a1"]);
    // Below `b`, in `b`'s column.
    const b = cellRect("b")!;
    expect(cellRect(detached!)).toEqual({ x: b.x, y: b.y + b.h, w: b.w, h: b.h });
    expect(b.y).toBe(0);
  });

  it("refuses to detach onto a pane outside the layout", () => {
    detachTab("a2", "a", "missing", "left");
    expect(runtimeLayoutStore.panes.a.tabs.map((t) => t.id)).toEqual(["a1", "a2"]);
  });

  it("lands a detached tab where the preview showed it, without undo history", () => {
    const tree = runtimeLayoutStore.tree!;
    const preview = dragHoverPreview({
      kind: "tab",
      source: "a",
      tab: "a2",
      target: null,
      zone: "top",
    })!;
    const previewed = gridDrag(preview, previewLayout(tree, preview)).landing;
    detachTab("a2", "a", null, "top");
    expect(cellRect(paneOfTab("a2")!)).toEqual(previewed);
    expect(previewed).toEqual({ x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT / 2 });
    // Undoing would drop the new pane from the tree while its session runs on.
    expect(canUndoLayout()).toBe(false);
  });

  it("drops a single-tab pane as a whole when its tab is detached", () => {
    detachTab("b1", "b", "a", "left");
    expect(paneOfTab("b1")).toBe("b");
    expect(cellRect("b")).toEqual(LEFT);
    expect(cellRect("a")).toEqual(RIGHT);
  });

  it("reorders a tab within its own strip", () => {
    moveTab("a1", "a", "a", 1);
    expect(runtimeLayoutStore.panes.a.tabs.map((t) => t.id)).toEqual(["a2", "a1"]);
  });

  it("moves the same tab into another pane's strip and focuses it there", () => {
    moveTab("a1", "a", "b", 0);
    expect(runtimeLayoutStore.panes.b.tabs.map((t) => t.id)).toEqual(["a1", "b1"]);
    expect(runtimeLayoutStore.panes.b.tabs[0]).toMatchObject({
      sessionId: "raum-a1",
      label: "first",
    });
    expect(runtimeLayoutStore.panes.b.activeTabId).toBe("a1");
    expect(runtimeLayoutStore.panes.a.tabs.map((t) => t.id)).toEqual(["a2"]);
    expect(runtimeLayoutStore.panes.a.activeTabId).toBe("a2");
    expect(focusedPaneId()).toBe("b");
  });

  it("closes the pane whose last tab moves out, keeping the tab", () => {
    expect(moveTabToPane("b1", "b", "a", 99)).toBe(true);
    expect(runtimeLayoutStore.panes.a.tabs.map((t) => t.id)).toEqual(["a1", "a2", "b1"]);
    expect(runtimeLayoutStore.panes.b).toBeUndefined();
    expect(cellRect("a")).toEqual({ x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT });
  });

  it("keeps the tab's project when it joins another project's pane", () => {
    setRuntimeLayout([
      { ...layoutCell("a", LEFT, [{ id: "a1", sessionId: "raum-a1" }]), projectSlug: "p" },
      { ...layoutCell("b", RIGHT, [{ id: "b1", sessionId: "raum-b1" }]), projectSlug: "q" },
    ]);
    expect(moveTabToPane("a1", "a", "b", 1)).toBe(true);
    expect(runtimeLayoutStore.panes.b.tabs[1]).toMatchObject({ id: "a1", projectSlug: "p" });
  });

  it("refuses to move a tab across kinds or before it has a session", () => {
    const half = LAYOUT_UNIT / 2;
    setRuntimeLayout([
      layoutCell("a", LEFT, [{ id: "a1", sessionId: "raum-a1" }, { id: "a2" }]),
      layoutCell("b", { ...RIGHT, h: half }, [{ id: "b1", sessionId: "raum-b1" }], "codex"),
      layoutCell("c", { ...RIGHT, y: half, h: half }, [{ id: "c1", sessionId: "raum-c1" }]),
    ]);
    expect(moveTabToPane("a1", "a", "b", 0)).toBe(false);
    expect(moveTabToPane("a2", "a", "c", 0)).toBe(false);
    expect(moveTabToPane("a1", "a", "missing", 0)).toBe(false);
    expect(runtimeLayoutStore.panes.a.tabs.map((t) => t.id)).toEqual(["a1", "a2"]);
  });
});

describe("drag-hover (contract 5)", () => {
  beforeEach(() => {
    __resetRuntimeLayoutForTests();
    setRuntimeLayout([
      layoutCell("a", LEFT, [
        { id: "a1", sessionId: "raum-a1" },
        { id: "a2", sessionId: "raum-a2" },
      ]),
      layoutCell("b", RIGHT, [{ id: "b1", sessionId: "raum-b1" }]),
    ]);
  });

  it("previews a pane landing at an edge of a pane or of the grid", () => {
    expect(dragHoverPreview({ kind: "pane", source: "b", target: "a", zone: "top" })).toEqual({
      sourceId: "b",
      targetId: "a",
      zone: "top",
      detach: null,
    });
    expect(dragHoverPreview({ kind: "pane", source: "b", target: null, zone: "left" })).toEqual({
      sourceId: "b",
      targetId: ROOT_TARGET,
      zone: "left",
      detach: null,
    });
  });

  it("previews nothing for no zone, a center zone, or panes the layout lacks", () => {
    const hover = (extra: Record<string, unknown>) =>
      dragHoverPreview({ kind: "pane", source: "b", target: "a", zone: "top", ...extra });
    expect(hover({ zone: null })).toBeNull();
    expect(hover({ zone: "center" })).toBeNull();
    expect(hover({ source: "missing" })).toBeNull();
    expect(hover({ target: "missing" })).toBeNull();
    expect(hover({ target: 7 })).toBeNull();
    expect(hover({ target: "b" })).toBeNull();
  });

  it("previews a tab detach as a new pane, its own pane included as a target", () => {
    const preview = dragHoverPreview({
      kind: "tab",
      source: "a",
      tab: "a2",
      target: "a",
      zone: "left",
    });
    expect(preview).toEqual({
      sourceId: "detach:a2",
      targetId: "a",
      zone: "left",
      detach: { fromPaneId: "a", tabId: "a2" },
    });
    // The snapshot names the tab's pane and where the new pane would land.
    expect(gridDrag(preview!, previewLayout(runtimeLayoutStore.tree!, preview!))).toEqual({
      source: "a",
      landing: { x: 0, y: 0, w: LAYOUT_UNIT / 4, h: LAYOUT_UNIT },
    });
  });

  it("drags the whole pane for the tab of a one-tab pane", () => {
    const tabOf = (source: string, tab: string) =>
      dragHoverPreview({
        kind: "tab",
        source,
        tab,
        target: source === "a" ? "b" : "a",
        zone: "left",
      });
    expect(tabOf("b", "b1")).toEqual({ sourceId: "b", targetId: "a", zone: "left", detach: null });
    expect(tabOf("a", "zz")).toBeNull();
    expect(gridDrag(tabOf("b", "b1")!, null)).toEqual({ source: "b" });
  });
});

describe("the native drag's events against the preview", () => {
  let settles: boolean[];
  let handler: ReturnType<typeof createGridDragHandler>;

  beforeEach(() => {
    vi.useFakeTimers();
    __resetRuntimeLayoutForTests();
    setRuntimeLayout([
      layoutCell("a", LEFT, [
        { id: "a1", sessionId: "raum-a1" },
        { id: "a2", sessionId: "raum-a2" },
      ]),
      layoutCell("b", RIGHT, [{ id: "b1", sessionId: "raum-b1" }]),
    ]);
    settles = [];
    handler = createGridDragHandler((animate) => settles.push(animate));
  });

  afterEach(() => {
    handler.dispose();
    vi.useRealTimers();
  });

  it("answers every new landing, previewing its zone or clearing for none", () => {
    handler.hover({ kind: "pane", source: "b", target: "a", zone: "top" });
    expect(externalDragPreview()).toMatchObject({ sourceId: "b", targetId: "a", zone: "top" });
    handler.hover({ kind: "pane", source: "b", target: null, zone: "left" });
    expect(externalDragPreview()).toMatchObject({ targetId: ROOT_TARGET, zone: "left" });
    handler.hover({ kind: "pane", source: "b", target: null, zone: null });
    expect(externalDragPreview()).toBeNull();
    // A hover with no landing is answered even when none was shown.
    handler.hover({ kind: "pane", source: "b", target: null, zone: null });
    expect(settles).toEqual([true, true, true, true]);
    // The layout itself is untouched until a drop.
    expect(cellRect("b")).toEqual(RIGHT);
  });

  it("switches straight from one landing to another, answering once", () => {
    // The grid may replace a landing with no `zone: null` in between.
    const shown: (string | null)[] = [];
    const stop = createRoot((dispose) => {
      createEffect(() => {
        const preview = externalDragPreview();
        shown.push(preview ? `${preview.targetId}:${preview.zone}` : null);
      });
      return dispose;
    });
    try {
      handler.hover({ kind: "pane", source: "b", target: "a", zone: "top" });
      handler.hover({ kind: "pane", source: "b", target: "a", zone: "left" });
      expect(externalDragPreview()).toMatchObject({ sourceId: "b", targetId: "a", zone: "left" });
      expect(settles).toEqual([true, true]);
      // Preview to preview: the real layout never shows in between.
      expect(shown).toEqual([null, "a:top", "a:left"]);
    } finally {
      stop();
    }
  });

  it("treats a repeated hover as a keep-alive: same preview, watchdog restarted, no answer", () => {
    const hover = { kind: "pane", source: "b", target: "a", zone: "top" };
    handler.hover(hover);
    const shown = externalDragPreview();
    expect(shown).not.toBeNull();
    // The grid repeats the hover every 2 s while the user holds still.
    for (let i = 0; i < 4; i++) {
      vi.advanceTimersByTime(EXTERNAL_PREVIEW_TIMEOUT_MS - 1000);
      handler.hover(hover);
      expect(externalDragPreview()).toBe(shown);
    }
    // Only the first hover was answered: a repeat publishes nothing.
    expect(settles).toEqual([true]);
    // Without hovers the preview ends after the timeout.
    vi.advanceTimersByTime(EXTERNAL_PREVIEW_TIMEOUT_MS - 1);
    expect(externalDragPreview()).toBe(shown);
    vi.advanceTimersByTime(1);
    expect(externalDragPreview()).toBeNull();
  });

  it("restores the real layout when the drag ends without a drop", () => {
    handler.hover({ kind: "pane", source: "b", target: "a", zone: "top" });
    handler.end(false);
    expect(externalDragPreview()).toBeNull();
    expect(settles).toEqual([true, true]);
  });

  it("keeps the preview after a committed end until the drop lands in one update", () => {
    handler.hover({ kind: "pane", source: "b", target: "a", zone: "top" });
    handler.end(true);
    // Not answered on its own: the drop that follows answers it.
    expect(settles).toEqual([true]);
    expect(externalDragPreview()).not.toBeNull();
    handler.paneDrop({ source: "b", target: "a", zone: "top" });
    expect(externalDragPreview()).toBeNull();
    expect(cellRect("b")).toEqual({ x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT / 2 });
    expect(settles).toEqual([true, true]);
    // The wait was cancelled: nothing else is published.
    vi.advanceTimersByTime(DROP_WAIT_MS * 2);
    expect(settles).toEqual([true, true]);
  });

  it("gives up waiting for a drop that never comes", () => {
    handler.hover({ kind: "pane", source: "b", target: "a", zone: "top" });
    handler.end(true);
    vi.advanceTimersByTime(DROP_WAIT_MS - 1);
    expect(externalDragPreview()).not.toBeNull();
    vi.advanceTimersByTime(1);
    expect(externalDragPreview()).toBeNull();
    expect(settles).toEqual([true, true]);
    expect(cellRect("b")).toEqual(RIGHT);
  });

  it("lands a previewed tab detach where it was previewed", () => {
    handler.hover({ kind: "tab", source: "a", tab: "a2", target: "b", zone: "bottom" });
    expect(externalDragPreview()?.detach).toEqual({ fromPaneId: "a", tabId: "a2" });
    handler.end(true);
    handler.tabDetach({ tab: "a2", fromPane: "a", target: "b", zone: "bottom" });
    expect(externalDragPreview()).toBeNull();
    const landed = paneOfTab("a2")!;
    expect(landed).not.toBe("a");
    expect(cellRect(landed)).toEqual({
      x: LAYOUT_UNIT / 2,
      y: LAYOUT_UNIT / 2,
      w: LAYOUT_UNIT / 2,
      h: LAYOUT_UNIT / 2,
    });
    expect(settles).toEqual([true, true]);
  });

  it("answers drops that change nothing, and drops a stale preview with them", () => {
    setExternalDragPreview({ sourceId: "b", targetId: "a", zone: "top", detach: null });
    handler.paneDrop({ source: "b", target: "b", zone: "left" });
    handler.tabDetach({ tab: "nope", fromPane: "a", target: "b", zone: "left" });
    handler.drop(() => undefined);
    expect(externalDragPreview()).toBeNull();
    expect(settles).toEqual([true, true, true]);
    expect(cellRect("b")).toEqual(RIGHT);
  });

  it("clears the preview and its wait when the grid goes away", () => {
    handler.hover({ kind: "pane", source: "b", target: "a", zone: "top" });
    handler.end(true);
    handler.dispose();
    expect(externalDragPreview()).toBeNull();
    vi.advanceTimersByTime(DROP_WAIT_MS);
    expect(settles).toEqual([true]);
    clearExternalDragPreview();
  });
});

describe("gridDividers", () => {
  it("emits one divider per boundary with a 6 px hit area in layout units", () => {
    const tree = split("row", [leaf("a"), leaf("b")], [0.25, 0.75]);
    const { dividers, bindings } = gridDividers(tree, BOUNDS);
    // 3 px each side of x = 2500 on a 2000 px wide canvas: 15 units.
    expect(dividers).toEqual([
      {
        id: "row:a|b",
        orientation: "vertical",
        rect: { x: 2485, y: 0, w: 30, h: 10000 },
        path: [],
        index: 0,
      },
    ]);
    expect(bindings.get(dividerKey([], 0))).toEqual({
      axis: "row",
      leftLeafIds: ["a"],
      rightLeafIds: ["b"],
      visibleLeafIds: ["a", "b"],
      pairStart: 0,
      pairEnd: 1,
    });
  });

  it("walks nested splits with their paths", () => {
    const tree = split("row", [leaf("a"), split("col", [leaf("b"), leaf("c"), leaf("d")])]);
    const { dividers, bindings } = gridDividers(tree, BOUNDS);
    expect(dividers.map((d) => [d.id, d.orientation, d.path, d.index])).toEqual([
      ["row:a|b,c,d", "vertical", [], 0],
      ["col:b|c", "horizontal", [1], 0],
      ["col:c|d", "horizontal", [1], 1],
    ]);
    // 3 px each side of y = 3333.3 on a 1000 px tall canvas: 30 units.
    const cd = dividers[2];
    expect(cd.rect.x).toBeCloseTo(5000);
    expect(cd.rect.w).toBeCloseTo(5000);
    expect(cd.rect.y).toBeCloseTo(6666.67 - 30, 1);
    expect(cd.rect.h).toBeCloseTo(60);
    const binding = bindings.get(dividerKey([1], 1));
    expect(binding?.leftLeafIds).toEqual(["c"]);
    expect(binding?.rightLeafIds).toEqual(["d"]);
    expect(binding?.visibleLeafIds).toEqual(["a", "b", "c", "d"]);
    expect(binding?.pairStart).toBeCloseTo(1 / 3);
    expect(binding?.pairEnd).toBeCloseTo(1);
  });

  it("has nothing for a single pane or no tree", () => {
    expect(gridDividers(leaf("a"), BOUNDS).dividers).toEqual([]);
    expect(gridDividers(null, BOUNDS).dividers).toEqual([]);
  });
});

describe("animate", () => {
  const motion = {
    durationMs: 160,
    easing: [0.2, 0.9, 0.25, 1] as [number, number, number, number],
  };
  const key = (panes: GridPaneInput[], extra: Partial<GridSnapshotInput> = {}, view = "p|*") =>
    motionKey(input({ panes, ...extra }), view);
  const two = [pane("a"), pane("b", { rect: { x: 5000, y: 0, w: 5000, h: 10000 } })];
  const one = [pane("a", { rect: FULL_RECT })];

  it("animates layout transitions", () => {
    expect(decideAnimate({ previous: key(two), next: key(one), gesture: false, motion })).toBe(
      motion,
    );
    expect(
      decideAnimate({
        previous: key(two),
        next: key(two, { maximized: "a" }),
        gesture: false,
        motion,
      }),
    ).toBe(motion);
  });

  it("does not animate the first snapshot, gestures, view switches or bounds changes", () => {
    expect(decideAnimate({ previous: null, next: key(one), gesture: false, motion })).toBeNull();
    expect(decideAnimate({ previous: key(two), next: key(one), gesture: true, motion })).toBeNull();
    expect(
      decideAnimate({ previous: key(two), next: key(one, {}, "q|*"), gesture: false, motion }),
    ).toBeNull();
    expect(
      decideAnimate({
        previous: key(two),
        next: key(one, { bounds: { ...BOUNDS, width: 1999 } }),
        gesture: false,
        motion,
      }),
    ).toBeNull();
    expect(
      decideAnimate({ previous: key(two), next: key(one), gesture: false, motion: null }),
    ).toBeNull();
    // The spotlight is a view of its own.
    expect(
      decideAnimate({ previous: key(two), next: key(one, {}, "x:all"), gesture: false, motion }),
    ).toBeNull();
  });

  it("moves the panes that stay across a worktree scope switch", () => {
    // dev keeps their frames and surfaces mounted and lets them glide.
    expect(
      decideAnimate({ previous: key(two), next: key(one, {}, "p|wt-1"), gesture: false, motion }),
    ).toBe(motion);
  });

  it("does not animate changes that move nothing", () => {
    const relabeled = [pane("a", { tabs: [tab("a-t1", { label: "new" })] }), two[1]];
    expect(
      decideAnimate({ previous: key(two), next: key(relabeled), gesture: false, motion }),
    ).toBeNull();
    // Hidden panes moving is not a visible transition either.
    const hiddenMoved = [...two, pane("c", { visible: false })];
    const hiddenMovedAgain = [...two, pane("c", { visible: false, rect: FULL_RECT })];
    expect(
      decideAnimate({
        previous: key(hiddenMoved),
        next: key(hiddenMovedAgain),
        gesture: false,
        motion,
      }),
    ).toBeNull();
  });

  it("parses CSS timing values", () => {
    expect(parseCubicBezier("cubic-bezier(0.2, 0.9, 0.25, 1)")).toEqual([0.2, 0.9, 0.25, 1]);
    expect(parseCubicBezier(" ease-out ")).toEqual([0, 0, 0.58, 1]);
    expect(parseCubicBezier("steps(4, end)")).toBeNull();
    expect(parseCubicBezier("")).toBeNull();
    expect(splitCssList("a, cubic-bezier(1, 2, 3, 4), b")).toEqual([
      "a",
      "cubic-bezier(1, 2, 3, 4)",
      "b",
    ]);
    expect(parseTimeMs("0.16s")).toBeCloseTo(160);
    expect(parseTimeMs("160ms")).toBe(160);
    expect(parseTimeMs("soon")).toBeNaN();
  });
});

/** `styles.css` without comments, whitespace collapsed. */
const CSS = stylesCss.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\s+/g, " ");

/** The declarations of every rule whose selector list ends with `selector`. */
function rules(selector: string): string[] {
  const needle = `${selector.replace(/\s+/g, " ")} {`;
  const out: string[] = [];
  for (let at = CSS.indexOf(needle); at >= 0; at = CSS.indexOf(needle, at + 1)) {
    const before = CSS.slice(0, at).trimEnd();
    if (before !== "" && !/[{},]$/.test(before)) continue;
    const open = at + needle.length;
    out.push(CSS.slice(open, CSS.indexOf("}", open)));
  }
  return out;
}

function rule(selector: string): string {
  const found = rules(selector);
  if (found.length === 0) throw new Error(`styles.css has no rule for ${selector}`);
  return found[0];
}

/**
 * The custom properties of `styles.css`'s `:root` rules — for `"light"` with
 * the light theme's `:root[data-kb-theme="light"]` over them — their `var()`s
 * resolved: what an engine computes on the document root before a theme
 * writes its chrome colors (which no grid token is).
 */
function rootTokens(kind: "dark" | "light"): Record<string, string> {
  const out: Record<string, string> = {};
  const take = (selector: string): void => {
    for (const body of rules(selector)) {
      for (const match of body.matchAll(/(--[\w-]+):\s*([^;]+);/g)) out[match[1]] = match[2].trim();
    }
  };
  take(":root");
  if (kind === "light") take(':root[data-kb-theme="light"]');
  const resolve = (value: string, depth = 0): string =>
    depth > 8
      ? value
      : value.replace(
          /var\((--[\w-]+)(?:,\s*([^()]*))?\)/g,
          (_, name: string, fallback: string | undefined) =>
            resolve(out[name] ?? fallback?.trim() ?? "", depth + 1),
        );
  for (const name of Object.keys(out)) out[name] = resolve(out[name]);
  return out;
}

/** A token reader over `tokens`, as `tokenReader` reads the live CSS. */
const readerOf =
  (tokens: Record<string, string>) =>
  (name: string): string =>
    tokens[name] ?? "";

/**
 * What the grid sent before its look moved to tokens, locked: `readGridStyle`
 * as it read the web chrome's rules in WebKit (the payload captured from the
 * pre-token code for every catalog theme; see `native/PLAN.md`, wave 7
 * clarifications (native-look)). Changed on purpose since: panes lie flat,
 * no shadow at rest or in focus, so light themes send what dark ones do.
 */
const LOCKED_STYLE = {
  dark: {
    motion: {
      move: { durationMs: 240, easing: [0.32, 0.72, 0, 1] },
      zoom: { durationMs: 320, easing: [0.32, 0.72, 0, 1] },
      dragReflow: { durationMs: 200, easing: [0.32, 0.72, 0, 1] },
      dragShrink: { durationMs: 240, easing: [0.32, 0.72, 0, 1], scale: 0.965 },
      enter: { durationMs: 280, easing: [0.32, 0.72, 0, 1], opacity: 0, scale: 0.96 },
      maximizeSiblings: {
        scale: 0.97,
        out: { durationMs: 140, easing: [0, 0, 0.58, 1] },
        in: { durationMs: 220, easing: [0, 0, 0.58, 1], delayMs: 100 },
      },
      border: { durationMs: 180, easing: [0, 0, 0.58, 1] },
      shadow: { durationMs: 240, easing: [0.25, 0.1, 0.25, 1] },
      dim: { durationMs: 180, easing: [0, 0, 0.58, 1] },
      controls: { durationMs: 150, easing: [0, 0, 0.58, 1] },
      // Added with the overlay fades (`--overlay-fade`).
      overlay: { durationMs: 150, easing: [0, 0, 0.58, 1] },
    },
    paneShadow: "none",
    paneShadowFocused: "none",
    paneShadowLift: "0px 4px 10px 0px rgba(0, 0, 0, 0.4), 0px 28px 56px -18px rgba(0, 0, 0, 0.7)",
    headerDimOpacity: 0.6,
    bodyDimOpacity: 0.6,
    headerControlsOpacity: 0.45,
    headerHeight: 33,
    bodyInset: 1,
    chromeFontSize: 11,
  },
  light: {},
};

/** `matchMedia` answering `prefers-reduced-motion` with `matches`. */
function reduceMotion(matches: boolean) {
  return vi.spyOn(window, "matchMedia").mockImplementation(
    (query: string) =>
      ({
        matches: matches && query.includes("prefers-reduced-motion"),
        media: query,
        addEventListener: () => undefined,
        removeEventListener: () => undefined,
      }) as unknown as MediaQueryList,
  );
}

describe("motion (contract 6)", () => {
  afterEach(() => vi.restoreAllMocks());

  it("reads every motion off its tokens", () => {
    // The fallback restates the tokens, so reading them must give the same.
    expect(readGridMotion(readerOf(rootTokens("dark")))).toEqual(FALLBACK_MOTION);
  });

  it("falls back per token, and leaves out a motion that does not run", () => {
    const tokens = rootTokens("dark");
    const read = (changes: Record<string, string | undefined>): GridSnapshot["theme"]["motion"] => {
      const next: Record<string, string> = { ...tokens };
      for (const [name, value] of Object.entries(changes)) {
        if (value === undefined) delete next[name];
        else next[name] = value;
      }
      return readGridMotion(readerOf(next));
    };
    // Under a millisecond: the motion does not run.
    expect(read({ "--pane-enter": "0ms" }).enter).toBeUndefined();
    expect(read({ "--pane-sibling-out": "0s" }).maximizeSiblings).toBeUndefined();
    // No delay: none sent.
    expect(read({ "--pane-sibling-in-delay": "0s" }).maximizeSiblings?.in).toEqual({
      durationMs: 220,
      easing: [0, 0, 0.58, 1],
    });
    // Missing or unreadable: the fallback's.
    expect(read({ "--pane-zoom": undefined }).zoom).toEqual(FALLBACK_MOTION.zoom);
    expect(read({ "--pane-ease": "steps(4)" }).move).toEqual(FALLBACK_MOTION.move);
    expect(read({ "--dnd-pane-shrink": "big" }).dragShrink?.scale).toBe(0.965);
    // Other values follow the tokens.
    expect(read({ "--pane-move": "0.3s", "--dnd-pane-shrink": "0.9" }).dragShrink).toEqual({
      durationMs: 300,
      easing: [0.32, 0.72, 0, 1],
      scale: 0.9,
    });
    expect(read({ "--pane-fade-ease": "linear" }).controls?.easing).toEqual([0, 0, 1, 1]);
  });

  it("reads no motion under reduced motion, as the web runs none", () => {
    // Production asks `matchMedia` before it reads a single duration.
    const root = document.createElement("div");
    document.body.appendChild(root);
    try {
      reduceMotion(true);
      expect(readGridStyle(readerOf(rootTokens("dark"))).motion).toEqual({});
      expect(readGridStyle().motion).toEqual({});
      const theme = readGridTheme(root);
      expect(theme.motion).toEqual({});
      // Without the preference and without readable tokens: the fallback.
      vi.restoreAllMocks();
      reduceMotion(false);
      expect(readGridStyle().motion).toEqual(FALLBACK_MOTION);
      expect(readGridTheme(root).motion).toEqual(FALLBACK_MOTION);
    } finally {
      root.remove();
    }
  });

  it("animates each kind of change with the web's motion for it", () => {
    const rest = { dragging: false, maximizing: false };
    expect(layoutMotion(FALLBACK_MOTION, rest)?.durationMs).toBe(240);
    expect(layoutMotion(FALLBACK_MOTION, { ...rest, maximizing: true })?.durationMs).toBe(320);
    // A drag wins: no maximize can run while panes are dragged.
    expect(layoutMotion(FALLBACK_MOTION, { dragging: true, maximizing: true })?.durationMs).toBe(
      200,
    );
    expect(layoutMotion({ move: FALLBACK_MOTION.move }, { ...rest, maximizing: true })).toBe(
      FALLBACK_MOTION.move,
    );
    expect(layoutMotion({}, rest)).toBeNull();
  });

  it("parses box shadows layer by layer, as tokens and as computed", () => {
    const rest = parseBoxShadow(
      "rgba(0, 0, 0, 0.5) 0px 1px 2px 0px, rgba(0, 0, 0, 0.6) 0px 6px 14px -8px",
    );
    expect(rest).toEqual([
      { x: 0, y: 1, blur: 2, spread: 0, color: "#000000", opacity: 0.5 },
      { x: 0, y: 6, blur: 14, spread: -8, color: "#000000", opacity: 0.6 },
    ]);
    // Sent as the CSS list the native theme parses.
    expect(formatBoxShadow(rest ?? [])).toBe(
      "0px 1px 2px 0px rgba(0, 0, 0, 0.5), 0px 6px 14px -8px rgba(0, 0, 0, 0.6)",
    );
    // The token as written (`--pane-shadow`) gives the same.
    expect(parseBoxShadow("0 1px 2px rgb(0 0 0 / 0.5), 0 6px 14px -8px rgb(0 0 0 / 0.6)")).toEqual(
      rest,
    );
    expect(formatBoxShadow([])).toBe("none");
    // Color last, a wide-gamut color, an inset layer (dropped), `none`.
    expect(
      parseBoxShadow("0px 2px 4px color(srgb 1 1 1 / 0.25), inset 0px 0px 0px 1px rgb(255, 0, 0)"),
    ).toEqual([{ x: 0, y: 2, blur: 4, spread: 0, color: "#ffffff", opacity: 0.25 }]);
    expect(parseBoxShadow("none")).toEqual([]);
    // Nothing the grid can draw: no list, another unit, no color or two, a
    // word that is neither, too few or too many lengths — in any layer.
    for (const unreadable of [
      "",
      "0 1em 2px rgb(0 0 0 / 0.5)",
      "0 1px 2px",
      "0 1px 2px rgb(0 0 0) rgb(1 1 1)",
      "0 1px 2px currentColor",
      "1px rgb(0 0 0)",
      "0 1px 2px 3px 4px rgb(0 0 0)",
      "0 1px 2px rgb(0 0 0 / 0.5), 0 6px 1rem rgb(0 0 0 / 0.6)",
    ]) {
      expect(parseBoxShadow(unreadable), unreadable).toBeNull();
    }
  });

  it("falls back for a shadow token it cannot draw, but keeps `none`", () => {
    const tokens = rootTokens("dark");
    const style = (shadow: string) =>
      readGridStyle(readerOf({ ...tokens, [GRID_TOKENS.shadow]: shadow })).paneShadow;
    expect(style("0 1em 2px rgb(0 0 0 / 0.5)")).toBe(FALLBACK_THEME.paneShadow);
    expect(style("")).toBe(FALLBACK_THEME.paneShadow);
    expect(style("none")).toBe("none");
  });
});

describe("the CSS the native grid reads", () => {
  afterEach(() => vi.restoreAllMocks());

  it("defines every token it reads on :root", () => {
    const tokens = rootTokens("dark");
    for (const name of [
      ...Object.values(GRID_TOKENS),
      "--app-canvas",
      "--terminal-bg",
      "--pane-border",
      "--pane-border-focus",
      "--foreground-subtle",
      "--selected",
      "--hover",
      "--active",
    ]) {
      expect(tokens[name] ?? "", name).not.toBe("");
    }
  });

  it("sends the look it sent before the tokens (locked), in dark and light", () => {
    reduceMotion(false);
    const dark = readGridStyle(readerOf(rootTokens("dark")));
    expect(dark).toEqual(LOCKED_STYLE.dark);
    expect(readGridStyle(readerOf(rootTokens("light")))).toEqual({
      ...LOCKED_STYLE.dark,
      ...LOCKED_STYLE.light,
    });
    // Reduced motion: only the motion goes.
    vi.restoreAllMocks();
    reduceMotion(true);
    expect(readGridStyle(readerOf(rootTokens("dark")))).toEqual({
      ...LOCKED_STYLE.dark,
      motion: {},
    });
  });

  it("keeps the fallbacks equal to the tokens", () => {
    const style = readGridStyle(readerOf(rootTokens("dark")));
    expect(style.motion).toEqual(FALLBACK_MOTION);
    const { motion: _, ...rest } = style;
    expect(rest).toEqual({
      paneShadow: FALLBACK_THEME.paneShadow,
      paneShadowFocused: FALLBACK_THEME.paneShadowFocused,
      paneShadowLift: FALLBACK_THEME.paneShadowLift,
      headerDimOpacity: FALLBACK_THEME.headerDimOpacity,
      bodyDimOpacity: FALLBACK_THEME.bodyDimOpacity,
      headerControlsOpacity: FALLBACK_THEME.headerControlsOpacity,
      headerHeight: FALLBACK_THEME.headerHeight,
      bodyInset: FALLBACK_THEME.bodyInset,
      chromeFontSize: FALLBACK_THEME.chromeFontSize,
    });
    const tokens = rootTokens("dark");
    expect(Number.parseFloat(tokens[GRID_TOKENS.radius])).toBe(FALLBACK_THEME.radius);
  });

  // The web surfaces and overlay frames under the native panes must move with
  // the very tokens the native grid reads, or the two drift apart.
  it("moves the web layers under the native panes with the same tokens", () => {
    const frame = rule(".leaf-frame");
    for (const edge of ["left", "right", "top", "bottom"]) {
      expect(frame).toContain(`${edge} var(--pane-move) var(--pane-ease)`);
      expect(rule("[data-dnd-root].maximize-anim .leaf-frame.pane-max-anim-target")).toContain(
        `${edge} var(--pane-zoom) var(--pane-ease)`,
      );
      expect(rule(".terminal-surface-frame.surface-motion")).toContain(
        `${edge} var(--pane-move) var(--pane-ease)`,
      );
      // During a native drag: the drag preview's reflow, which is what
      // `animate` carries then (`motion.dragReflow`).
      expect(
        rule("[data-dnd-root][data-native-drag] .terminal-surface-frame.surface-motion"),
      ).toContain(`${edge} var(--pane-drag-reflow) var(--pane-ease)`);
    }
    // The native frame's edge, transparent: the body offsets count it.
    expect(frame).toContain("border: var(--pane-border-width) solid transparent");
    expect(frame).toContain("border-radius: var(--pane-radius)");
    expect(
      rule("[data-dnd-root][data-native-drag] .terminal-surface-frame.surface-motion"),
    ).toContain("transform var(--pane-move) var(--pane-ease)");
    expect(
      rule(
        "[data-dnd-root][data-native-drag] .terminal-surface-frame:not([data-native-drag-source])",
      ),
    ).toContain("transform: scale(var(--dnd-pane-shrink))");
    expect(rule(".leaf-frame.pane-entering")).toContain(
      "animation: pane-enter var(--pane-enter) var(--pane-ease) backwards",
    );
    expect(rule("@keyframes pane-enter")).toContain(
      "opacity: var(--pane-enter-opacity); transform: scale(var(--pane-enter-scale))",
    );
    const maximizedSibling = rule(
      "[data-dnd-root]:has(.leaf-frame.pane-maximized) .leaf-frame:not(.pane-maximized)",
    );
    expect(maximizedSibling).toContain("transform: scale(var(--pane-sibling-scale))");
    expect(maximizedSibling).toContain("opacity var(--pane-sibling-out) var(--pane-fade-ease)");
    expect(rule("[data-dnd-root].maximize-anim .leaf-frame:not(.pane-max-anim-target)")).toContain(
      "opacity var(--pane-sibling-in) var(--pane-fade-ease) var(--pane-sibling-in-delay)",
    );
    expect(
      rule(
        ".terminal-surface-layer:has(.terminal-surface-frame.surface-focused) .terminal-surface-frame:not(.surface-focused) .terminal-surface-body",
      ),
    ).toContain("opacity: var(--pane-body-dim-opacity)");
    const body = rules(".terminal-surface-body").find((b) => b.includes("top:")) ?? "";
    expect(body).toContain("top: var(--pane-header-height)");
    for (const edge of ["right", "bottom", "left"]) {
      expect(body).toContain(`${edge}: var(--pane-body-inset)`);
    }
    expect(rules(".terminal-surface-body").join(" ")).toContain(
      "transition: opacity var(--pane-dim-fade) var(--pane-fade-ease)",
    );
  });
});

describe("readGridTheme", () => {
  /** Let `getComputedStyle` resolve `var(--x)` on the color probe, which
   *  jsdom does not do: `tokens` stands in for the theme's custom properties.
   *  `grid` gives `root` (the grid root) the grid tokens it inherits. */
  function withTokens(
    tokens: Record<string, string>,
    grid?: { root: Element; tokens: Record<string, string> },
  ): void {
    const real = window.getComputedStyle.bind(window);
    vi.spyOn(window, "getComputedStyle").mockImplementation((el, pseudo) => {
      const style = real(el, pseudo);
      if (grid && el === grid.root) {
        return new Proxy(style, {
          get: (target, key) => {
            if (key === "getPropertyValue") {
              return (name: string) =>
                name.startsWith("--") ? (grid.tokens[name] ?? "") : target.getPropertyValue(name);
            }
            const value: unknown = Reflect.get(target, key, target);
            return typeof value === "function" ? value.bind(target) : value;
          },
        });
      }
      const name = /^var\((--[\w-]+)\)$/.exec((el as HTMLElement).style?.color ?? "")?.[1];
      if (!name) return style;
      // As the engine does: `var()` of a missing token is invalid at
      // computed-value time, so the probe keeps the color it inherits (its
      // parent's, else the body's text color).
      const inherited = (): string =>
        (el.parentElement as HTMLElement | null)?.style.color || "rgb(250, 250, 250)";
      return new Proxy(style, {
        get: (target, key) => {
          if (key === "color") return tokens[name] ?? inherited();
          const value: unknown = Reflect.get(target, key, target);
          return typeof value === "function" ? value.bind(target) : value;
        },
      });
    });
  }

  afterEach(() => {
    vi.restoreAllMocks();
    document.body.innerHTML = "";
  });

  it("lays a translucent terminal background on the canvas, not on --background", () => {
    const root = document.createElement("div");
    document.body.appendChild(root);
    // A red `--background` would show through if the pane sat on it.
    const theme = (terminalBg: string) => {
      vi.restoreAllMocks();
      withTokens({
        "--background": "rgb(255, 0, 0)",
        "--app-canvas": "rgb(0, 0, 255)",
        "--terminal-bg": terminalBg,
      });
      return readGridTheme(root);
    };
    const half = theme("rgba(0, 0, 0, 0.5)");
    expect(half.canvas).toBe("#0000ff");
    expect(half.pane).toBe("#000080");
    // Fully transparent: the pane is the canvas.
    expect(theme("rgba(0, 0, 0, 0)").pane).toBe("#0000ff");
    // Opaque: unchanged.
    expect(theme("rgb(20, 20, 24)").pane).toBe("#141418");
  });

  it("takes a color's fallback when its token is missing, not the inherited text color", () => {
    const root = document.createElement("div");
    document.body.appendChild(root);
    // No review-link tokens, no state colors, no chip fills.
    withTokens({
      "--background": "rgb(20, 20, 24)",
      "--foreground": "rgb(250, 250, 250)",
      "--app-canvas": "rgb(20, 20, 24)",
      "--terminal-bg": "rgb(20, 20, 24)",
    });
    const theme = readGridTheme(root);
    expect(theme).toMatchObject({
      headerReviewLink: FALLBACK_THEME.headerReviewLink,
      headerReviewLinkHover: FALLBACK_THEME.headerReviewLinkHover,
      stateWaiting: FALLBACK_THEME.stateWaiting,
      danger: FALLBACK_THEME.danger,
      tabActive: FALLBACK_THEME.tabActive,
    });
    // No project color: the foreground, as the CSS falls back.
    expect(theme.projectAccent).toBe("#fafafa");
  });

  it("takes the look from the tokens the grid root inherits, a theme's overrides included", () => {
    const root = document.createElement("div");
    document.body.appendChild(root);
    withTokens(
      {
        "--background": "rgb(20, 20, 24)",
        "--app-canvas": "rgb(0, 0, 255)",
        "--terminal-bg": "rgb(20, 20, 24)",
        // The engine resolves the review-link mixes; here they are given.
        [GRID_TOKENS.reviewLinkHeader]: "rgb(30, 30, 30)",
        [GRID_TOKENS.reviewLinkHeaderHover]: "rgb(40, 40, 40)",
      },
      { root, tokens: rootTokens("light") },
    );
    const theme = readGridTheme(root);
    expect(theme).toMatchObject({
      ...LOCKED_STYLE.light,
      paneShadowLift: LOCKED_STYLE.dark.paneShadowLift,
      headerHeight: 33,
      bodyInset: 1,
      chromeFontSize: 11,
      radius: 12,
      headerDimOpacity: 0.6,
      bodyDimOpacity: 0.6,
      headerControlsOpacity: 0.45,
      accent: "#38bdf8",
      headerReviewLink: "#1e1e1e",
      headerReviewLinkHover: "#282828",
    });
    expect(theme.motion).toEqual(LOCKED_STYLE.dark.motion);
    // The keys the native grid does not decode are not sent.
    for (const key of [
      "paneEase",
      "paneMoveMs",
      "paneZoomMs",
      "stateWorking",
      "header",
      "headerBorder",
      "paneSheen",
      "headerFocused",
      "headerTextFocused",
      "headerTextMutedFocused",
      "tabTextFocused",
      "tabActiveFocused",
      "tabIdleFocused",
      "tabHoverFocused",
    ]) {
      expect(theme, key).not.toHaveProperty(key);
    }
  });
});

describe("colors", () => {
  it("parses the forms a computed color takes", () => {
    expect(parseCssColor("#141418")).toEqual([20, 20, 24, 1]);
    expect(parseCssColor("#fff")).toEqual([255, 255, 255, 1]);
    expect(parseCssColor("#00000080")).toEqual([0, 0, 0, 128 / 255]);
    expect(parseCssColor("rgb(20, 20, 24)")).toEqual([20, 20, 24, 1]);
    expect(parseCssColor("rgba(0, 0, 0, 0.55)")).toEqual([0, 0, 0, 0.55]);
    expect(parseCssColor("rgb(0 0 0 / 55%)")).toEqual([0, 0, 0, 0.55]);
    expect(parseCssColor("color(srgb 1 0.5 0 / 0.5)")).toEqual([255, 127.5, 0, 0.5]);
    expect(parseCssColor("transparent")).toEqual([0, 0, 0, 0]);
    expect(parseCssColor("lab(50 10 10)")).toBeNull();
    expect(parseCssColor("var(--x)")).toBeNull();
    expect(parseCssColor("")).toBeNull();
  });

  it("converts oklab and oklch to sRGB", () => {
    // `--foreground` of raum-default-dark.
    expect(toHex(parseCssColor("oklch(0.985 0 0)")!)).toBe("#fafafa");
    // `color-mix(in oklab, oklch(0.985 0 0) 16%, transparent)`, computed.
    const selected = parseCssColor("oklab(0.985 0 0 / 0.16)")!;
    expect(toHex(selected)).toBe("#fafafa");
    expect(selected[3]).toBeCloseTo(0.16);
    expect(toHex(parseCssColor("oklch(62.8% 0.2577 29.23)")!)).toBe("#ff0000");
    expect(toHex(parseCssColor("oklab(0.452 -0.0325 -0.3115)")!)).toBe("#0000ff");
  });

  it("parses hsl() in both syntaxes", () => {
    expect(parseCssColor("hsl(240, 100%, 50%)")).toEqual([0, 0, 255, 1]);
    expect(parseCssColor("hsla(0, 100%, 50%, 0.25)")).toEqual([255, 0, 0, 0.25]);
    expect(parseCssColor("hsl(120 100% 25% / 0.5)")).toEqual([0, 127.5, 0, 0.5]);
    expect(toHex(parseCssColor("hsl(0deg 0% 100%)")!)).toBe("#ffffff");
  });

  it("resolves any color through the engine, cached, and nothing that is not one", () => {
    const blue = resolveCssColor("hsl(240, 100%, 50%)");
    expect(blue).toEqual([0, 0, 255, 1]);
    expect(resolveCssColor("hsl(240, 100%, 50%)")).toBe(blue);
    expect(resolveCssColor("not-a-color")).toBeNull();
    expect(resolveCssColor("")).toBeNull();
    expect(resolveCssColor(undefined)).toBeNull();
  });

  it("keeps a translucent overlay's hue instead of a black veil", () => {
    // `oklab()` is what WebKit computes for a `color-mix(in oklab, …)` backdrop.
    const veil = paintColor("oklab(0.452 -0.0325 -0.3115 / 0.5)")!;
    expect(veil[2]).toBeCloseTo(1, 2);
    expect(veil[0]).toBeCloseTo(0, 2);
    expect(veil[3]).toBe(0.5);
    expect(paintColor("rgba(0, 0, 0, 0.55)")).toEqual([0, 0, 0, 0.55]);
    expect(paintColor("nonsense")).toBeNull();
  });

  it("composites translucent tokens over what they sit on", () => {
    const background: [number, number, number, number] = [20, 20, 24, 1];
    // 250 · 0.16 + 20 · 0.84 = 56.8 → 0x39; 250 · 0.16 + 24 · 0.84 = 60.2 → 0x3c.
    expect(toHex(over([250, 250, 250, 0.16], background))).toBe("#39393c");
    expect(toHex(over([255, 255, 255, 0], background))).toBe("#141418");
    expect(toHex(over([255, 0, 0, 1], background))).toBe("#ff0000");
  });
});

describe("terminal appearance (theme.terminal)", () => {
  const PALETTE = {
    black: "#000",
    red: "#ff0000",
    green: "#00ff0080",
    yellow: "rgb(255, 255, 0)",
    blue: "hsl(240, 100%, 50%)",
    magenta: "not-a-color",
    cyan: "#0ff",
    white: "#e5e5e5",
    brightBlack: "#666666",
    brightRed: "#f14c4c",
    brightGreen: "#23d18b",
    brightYellow: "#f5f543",
    brightBlue: "#3b8eea",
    brightMagenta: "#d670d6",
    brightCyan: "#29b8db",
    brightWhite: "#fff",
  };

  it("sends every color syntax as opaque hex, and the palette per slot", () => {
    const terminal = terminalAppearance(
      { background: "#fff", foreground: "#333", cursor: "#000000ff", ...PALETTE },
      { fontSize: 13 },
    );
    expect(terminal.background).toBe("#ffffff");
    expect(terminal.foreground).toBe("#333333");
    expect(terminal.cursor).toBe("#000000");
    expect(terminal.palette).toEqual([
      "#000000",
      "#ff0000",
      // `#00ff0080` (alpha 128/255) over the white background.
      "#7fff7f",
      "#ffff00",
      "#0000ff",
      null,
      "#00ffff",
      "#e5e5e5",
      "#666666",
      "#f14c4c",
      "#23d18b",
      "#f5f543",
      "#3b8eea",
      "#d670d6",
      "#29b8db",
      "#ffffff",
    ]);
    expect(terminal.palette?.filter((slot) => slot === null)).toHaveLength(1);
  });

  it("composites a translucent selection and background over what they sit on", () => {
    const terminal = terminalAppearance(
      { background: "#000000", selectionBackground: "#ffffff4d" },
      { fontSize: 13 },
    );
    expect(terminal.selectionBackground).toBe("#4d4d4d");
    // A translucent background lies on the pane fill.
    expect(
      terminalAppearance({ background: "#ffffff80" }, { fontSize: 13, base: [0, 0, 0, 1] })
        .background,
    ).toBe("#808080");
  });

  it("carries the cursor text, selection text, bold and line height, all optional", () => {
    const terminal = terminalAppearance(
      {
        background: "#1e1e1e",
        cursorAccent: "#1e1e1e",
        selectionForeground: "rgb(255 255 255)",
      },
      { fontSize: 14, boldIsBright: true, lineHeight: 1.1 },
    );
    expect(terminal).toEqual({
      fontSize: 14,
      background: "#1e1e1e",
      cursorText: "#1e1e1e",
      selectionForeground: "#ffffff",
      boldIsBright: true,
      lineHeight: 1.1,
    });
    // A theme that sets nothing sends only the font size.
    expect(terminalAppearance({}, { fontSize: 13 })).toEqual({ fontSize: 13 });
    // The live one uses the terminals' font settings (`terminalFont.ts`).
    const live = currentTerminalAppearance();
    expect(live.boldIsBright).toBe(true);
    expect(live.lineHeight).toBe(TERMINAL_LINE_HEIGHT);
  });
});

describe("the published snapshot", () => {
  afterEach(() => {
    clearReviewPicker();
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockResolvedValue(undefined);
  });

  it("names no focused pane while the review picker is open", async () => {
    __resetRuntimeLayoutForTests();
    setRuntimeLayout([
      layoutCell("a", { x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT }, [
        { id: "a1", sessionId: "raum-a1" },
      ]),
    ]);
    setFocusedPaneId("a");
    const applied: GridSnapshot[] = [];
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "native_grid_status") return { loaded: true, reason: null };
      if (command === "native_grid_apply") {
        applied.push((args as { snapshot: GridSnapshot }).snapshot);
        return null;
      }
      return undefined;
    });
    const root = document.createElement("div");
    document.body.appendChild(root);
    const dispose = createRoot((dispose) => {
      useNativeGrid({
        root: () => root,
        surfaces: () => [surface("a1", { cellId: "a", sessionId: "raum-a1" })],
        tree: () => leaf("a"),
        preview: () => null,
        maximized: () => null,
        crossProjectMode: () => null,
        viewKey: () => "p|*",
      });
      return dispose;
    });
    const last = (): GridSnapshot | undefined => applied[applied.length - 1];
    try {
      await vi.waitFor(() => expect(last()?.focused).toBe("a"));
      // Opening the picker hands the keyboard to the webview…
      expect(startReview("a")).toBe(true);
      await vi.waitFor(() => expect(last()?.focused).toBeNull());
      // …and closing it gives it back to the pane.
      clearReviewPicker();
      await vi.waitFor(() => expect(last()?.focused).toBe("a"));
    } finally {
      dispose();
      root.remove();
    }
  });

  it("sends an empty motion and no animation under reduced motion", async () => {
    vi.spyOn(window, "matchMedia").mockImplementation(
      (query: string) =>
        ({
          matches: query.includes("prefers-reduced-motion"),
          media: query,
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
        }) as unknown as MediaQueryList,
    );
    __resetRuntimeLayoutForTests();
    setRuntimeLayout([
      layoutCell("a", LEFT, [{ id: "a1", sessionId: "raum-a1" }]),
      layoutCell("b", RIGHT, [{ id: "b1", sessionId: "raum-b1" }]),
    ]);
    const applied: GridSnapshot[] = [];
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "native_grid_status") return { loaded: true, reason: null };
      if (command === "native_grid_apply") {
        applied.push((args as { snapshot: GridSnapshot }).snapshot);
        return null;
      }
      return undefined;
    });
    const at = (cellId: string, rect: { x: number; y: number; w: number; h: number }) =>
      surface(`${cellId}1`, {
        cellId,
        sessionId: `raum-${cellId}1`,
        rect: { id: cellId, ...rect },
      });
    const [surfaces, setSurfaces] = createSignal([at("a", LEFT), at("b", RIGHT)]);
    const root = document.createElement("div");
    document.body.appendChild(root);
    const dispose = createRoot((dispose) => {
      useNativeGrid({
        root: () => root,
        surfaces,
        tree: () => split("row", [leaf("a"), leaf("b")]),
        preview: () => null,
        maximized: () => null,
        crossProjectMode: () => null,
        viewKey: () => "p|*",
      });
      return dispose;
    });
    const last = (): GridSnapshot | undefined => applied[applied.length - 1];
    try {
      await vi.waitFor(() => expect(last()?.panes).toHaveLength(2));
      expect(last()?.theme.motion).toEqual({});
      const wide = { x: 0, y: 0, w: 7000, h: LAYOUT_UNIT };
      setSurfaces([at("a", wide), at("b", { x: 7000, y: 0, w: 3000, h: LAYOUT_UNIT })]);
      await vi.waitFor(() => expect(last()?.panes[0].rect).toEqual(wide));
      expect(last()?.animate).toBeNull();
    } finally {
      dispose();
      root.remove();
      vi.restoreAllMocks();
    }
  });

  it("moves on the web panes' clock, and names the panes entering", async () => {
    __resetRuntimeLayoutForTests();
    setRuntimeLayout([
      layoutCell("a", LEFT, [{ id: "a1", sessionId: "raum-a1" }]),
      layoutCell("b", RIGHT, [{ id: "b1", sessionId: "raum-b1" }]),
    ]);
    const applied: GridSnapshot[] = [];
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      if (command === "native_grid_status") return { loaded: true, reason: null };
      if (command === "native_grid_apply") {
        applied.push((args as { snapshot: GridSnapshot }).snapshot);
        return null;
      }
      return undefined;
    });
    const at = (cellId: string, rect: { x: number; y: number; w: number; h: number }) =>
      surface(`${cellId}1`, {
        cellId,
        sessionId: `raum-${cellId}1`,
        rect: { id: cellId, ...rect },
      });
    const [surfaces, setSurfaces] = createSignal([at("a", LEFT), at("b", RIGHT)]);
    const [maximized, setMaximized] = createSignal<string | null>(null);
    const tracker = createPaneEnterTracker();
    tracker.update(["a", "b"], true);
    const root = document.createElement("div");
    document.body.appendChild(root);
    const dispose = createRoot((dispose) => {
      useNativeGrid({
        root: () => root,
        surfaces,
        tree: () => split("row", [leaf("a"), leaf("b")]),
        preview: () => null,
        maximized,
        crossProjectMode: () => null,
        viewKey: () => "p|*",
      });
      return dispose;
    });
    const last = (): GridSnapshot | undefined => applied[applied.length - 1];
    try {
      await vi.waitFor(() => expect(last()?.panes).toHaveLength(2));
      expect(last()?.animate).toBeNull();
      // A reflow moves on `--pane-move`.
      const wide = { x: 0, y: 0, w: 7000, h: LAYOUT_UNIT };
      const narrow = { x: 7000, y: 0, w: 3000, h: LAYOUT_UNIT };
      setSurfaces([at("a", wide), at("b", narrow)]);
      await vi.waitFor(() => expect(last()?.panes[0].rect).toEqual(wide));
      expect(last()?.animate).toEqual(FALLBACK_MOTION.move);
      // A maximize zooms on `--pane-zoom`, as `.maximize-anim` does.
      toggleMaximize("a");
      setMaximized("a");
      await vi.waitFor(() => expect(last()?.maximized).toBe("a"));
      expect(last()?.animate).toEqual(FALLBACK_MOTION.zoom);
      expect(last()?.theme.motion).toEqual(FALLBACK_MOTION);
      // A pane that joins the layout plays its entrance.
      toggleMaximize("a");
      setMaximized(null);
      tracker.update(["a", "b", "c"], true);
      setSurfaces([
        at("a", LEFT),
        at("b", { ...RIGHT, h: LAYOUT_UNIT / 2 }),
        at("c", {
          x: LAYOUT_UNIT / 2,
          y: LAYOUT_UNIT / 2,
          w: LAYOUT_UNIT / 2,
          h: LAYOUT_UNIT / 2,
        }),
      ]);
      await vi.waitFor(() => expect(last()?.panes).toHaveLength(3));
      expect(last()?.panes.map((p) => p.entering ?? false)).toEqual([false, false, true]);
    } finally {
      tracker.dispose();
      dispose();
      root.remove();
    }
  });
});

describe("native terminals (contract 7)", () => {
  type Call = [string, unknown];
  interface Grid {
    applied: GridSnapshot[];
    calls: Call[];
    root: HTMLElement;
    /** Deliver a `native-grid:event`, as the backend forwards it. */
    emit(payload: Record<string, unknown>): void;
    /** The `native_grid_search` calls so far, as `[sessionId, query, direction]`. */
    searches(): [string, string, number][];
    dispose(): void;
  }

  const SHELL = "raum-a1";
  const AGENT = "raum-b1";

  /** Panes side by side under a running grid, one tab each: pane `x` holds
   *  tab `x1` with session `raum-x1`. By default a shell pane `a` and a
   *  Claude pane `b`. */
  /** The cross-project spotlight the grids show (`null`: the project view). */
  const [spotlightMode, setSpotlightMode] = createSignal<string | null>(null);

  async function startGrid(
    kinds: Record<string, RuntimeCell["kind"]> = { a: "shell", b: "claude-code" },
  ): Promise<Grid> {
    const ids = Object.keys(kinds);
    const width = LAYOUT_UNIT / ids.length;
    const rectOf = (i: number) => ({ x: i * width, y: 0, w: width, h: LAYOUT_UNIT });
    __resetRuntimeLayoutForTests();
    setRuntimeLayout(
      ids.map((id, i) =>
        layoutCell(id, rectOf(i), [{ id: `${id}1`, sessionId: `raum-${id}1` }], kinds[id]),
      ),
    );
    const applied: GridSnapshot[] = [];
    const calls: Call[] = [];
    vi.mocked(invoke).mockImplementation(async (command: string, args?: unknown) => {
      calls.push([command, args]);
      if (command === "native_grid_status") return { loaded: true, reason: null };
      if (command === "native_grid_apply") {
        applied.push((args as { snapshot: GridSnapshot }).snapshot);
        return null;
      }
      return undefined;
    });
    const at = (cellId: string, i: number) =>
      surface(`${cellId}1`, {
        cellId,
        kind: kinds[cellId] as TerminalSurfaceDescriptor["kind"],
        sessionId: `raum-${cellId}1`,
        rect: { id: cellId, ...rectOf(i) },
      });
    const root = document.createElement("div");
    document.body.appendChild(root);
    const dispose = createRoot((dispose) => {
      useNativeGrid({
        root: () => root,
        surfaces: () => ids.map((id, i) => at(id, i)),
        tree: () =>
          split(
            "row",
            ids.map((id) => leaf(id)),
          ),
        preview: () => null,
        maximized: () => null,
        crossProjectMode: spotlightMode,
        viewKey: () => "p|*",
      });
      return dispose;
    });
    await vi.waitFor(() => expect(applied.length).toBeGreaterThan(0));
    await vi.waitFor(() => expect(nativeGridActive()).toBe(true));
    await vi.waitFor(() =>
      expect(vi.mocked(listen).mock.calls.some(([name]) => name === "native-grid:event")).toBe(
        true,
      ),
    );
    const handler = vi
      .mocked(listen)
      .mock.calls.find(([name]) => name === "native-grid:event")?.[1] as (event: {
      payload: unknown;
    }) => void;
    return {
      applied,
      calls,
      root,
      emit: (payload) => handler({ payload }),
      searches: () =>
        calls
          .filter(([command]) => command === "native_grid_search")
          .map(([, args]) => {
            const a = args as { sessionId: string; query: string; direction: number };
            return [a.sessionId, a.query, a.direction];
          }),
      dispose: () => {
        if (!root.isConnected) return;
        dispose();
        root.remove();
      },
    };
  }

  afterEach(() => {
    vi.useRealTimers();
    setSpotlightMode(null);
    setSessionParked(SHELL, false);
    setSessionParked(AGENT, false);
    __resetTerminalStoreForTests();
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockResolvedValue(undefined);
  });

  it("changes nothing for chrome events of the spotlight's read-only panes", async () => {
    const grid = await startGrid();
    try {
      setSpotlightMode("working");
      await vi.waitFor(() => expect(grid.applied.at(-1)?.panes[0]?.spotlight).toBe(true));
      const tile = grid.applied.at(-1)?.panes.find((pane) => pane.visible && pane.cellId === "b");
      expect(tile).toBeDefined();
      const pane = tile!.id;
      const before = JSON.stringify(runtimeLayoutStore.panes);
      for (const event of [
        { type: "tab-new", pane },
        { type: "tab-select", pane, tab: "b1" },
        { type: "tab-close", pane, tab: "b1" },
        { type: "pane-minimize", pane },
        { type: "pane-maximize-toggle", pane },
        { type: "pane-close", pane },
        { type: "pane-review", pane, tab: "b1" },
        { type: "pane-reference", pane, tab: "b1" },
        { type: "command-press", pane, tab: "b1", index: 0, x: 10, y: 10 },
        { type: "tab-rename", pane, tab: "b1", label: "renamed" },
      ]) {
        grid.emit(event);
      }
      grid.emit({ type: "context-menu", area: "header", pane, tab: "b1", x: 10, y: 10 });
      await callsReturn();

      expect(JSON.stringify(runtimeLayoutStore.panes)).toBe(before);
      expect(maximizedPaneId()).toBeNull();
      expect(grid.calls.map(([command]) => command)).not.toContain("terminal_kill");
      expect(grid.calls.map(([command]) => command)).not.toContain("session_reference_copy");
      expect(tabMenu()).toBeNull();
      expect(commandMenu()).toBeNull();
      expect(pendingReviewPicker()).toBeNull();

      // Back in the project view, the same events act again.
      setSpotlightMode(null);
      await vi.waitFor(() => expect(grid.applied.at(-1)?.panes[0]?.spotlight).toBeUndefined());
      grid.emit({ type: "pane-maximize-toggle", pane: "b" });
      expect(maximizedPaneId()).toBe("b");
    } finally {
      grid.dispose();
    }
  });

  it("closes the toasts when the user presses in a pane, which the webview never sees", async () => {
    const grid = await startGrid();
    const stopPress = installToastPressElsewhere(() => [{ id: "copied" }]);
    const dismiss = vi.spyOn(toast, "dismiss");
    try {
      grid.emit({ type: "focus", pane: "b", tab: "b1" });
      expect(dismiss).toHaveBeenCalledWith("copied");
    } finally {
      dismiss.mockRestore();
      stopPress();
      grid.dispose();
    }
  });

  it("copies the session reference of the tab the header's link button names", async () => {
    const grid = await startGrid();
    try {
      grid.emit({ type: "pane-reference", pane: "b", tab: "b1" });
      // No tab: the pane's active one.
      grid.emit({ type: "pane-reference", pane: "b" });
      await callsReturn();

      expect(grid.calls.filter(([command]) => command === "session_reference_copy")).toEqual([
        ["session_reference_copy", { sessionId: AGENT }],
        ["session_reference_copy", { sessionId: AGENT }],
      ]);
      // Each copy is confirmed on the button itself.
      expect(
        grid.calls.filter(
          ([command, args]) =>
            command === "native_grid_perform" &&
            (args as { action?: string }).action === "reference-copied",
        ),
      ).toEqual([
        ["native_grid_perform", { sessionId: AGENT, action: "reference-copied" }],
        ["native_grid_perform", { sessionId: AGENT, action: "reference-copied" }],
      ]);
    } finally {
      grid.dispose();
    }
  });

  it("sends an agent's suggested commands with its tab, and a press opens the menu or runs it where chosen", async () => {
    __resetSuggestedCommandsForTests();
    const grid = await startGrid();
    try {
      setSuggestion({
        session_id: AGENT,
        harness: "claude-code",
        at_ms: 1,
        commands: [
          { text: "make", origin: "block", needs_tty: false, multiline: false },
          { text: "make test", origin: "block", needs_tty: false, multiline: false },
        ],
      });
      const agentTab = () => grid.applied.at(-1)?.panes.find((p) => p.id === "b")?.tabs[0];
      await vi.waitFor(() =>
        expect(agentTab()?.commands).toEqual([
          { index: 0, text: "make" },
          { index: 1, text: "make test" },
        ]),
      );

      // Malformed presses do nothing.
      grid.emit({ type: "command-press", pane: "b", tab: "b1", x: 10, y: 20 });
      grid.emit({ type: "command-press", pane: "b", tab: "b1", index: 1 });
      expect(commandMenu()).toBeNull();

      // The first press opens the menu under the button; nothing runs yet.
      grid.emit({ type: "command-press", pane: "b", tab: "b1", index: 1, x: 10, y: 20 });
      expect(commandMenu()).toMatchObject({
        target: { sessionId: AGENT, cellId: "b" },
        kind: "claude-code",
        index: 1,
        x: 10,
        y: 20,
      });
      expect(Object.keys(runtimeLayoutStore.panes)).toHaveLength(2);
      expect(grid.calls.map(([command]) => command)).not.toContain("agent_run_suggested");
      // The grid draws that button pressed meanwhile.
      await vi.waitFor(() => expect(agentTab()?.commands?.[1].open).toBe(true));

      // Once the user chose, the buttons say where, and a press runs the
      // command there; a right-click opens the menu all the same.
      closeCommandMenu();
      runSuggested({ sessionId: AGENT, cellId: "b" }, 0, "agent");
      await vi.waitFor(() => expect(agentTab()?.commands?.[1].run).toBe("Run in Claude"));
      grid.emit({ type: "command-press", pane: "b", tab: "b1", index: 1, x: 10, y: 20 });
      expect(commandMenu()).toBeNull();
      await vi.waitFor(() =>
        expect(grid.calls.filter(([command]) => command === "agent_run_suggested")).toHaveLength(2),
      );
      grid.emit({ type: "command-press", pane: "b", tab: "b1", index: 1, menu: true, x: 1, y: 2 });
      expect(commandMenu()).toMatchObject({ index: 1, x: 1, y: 2 });
    } finally {
      grid.dispose();
      __resetSuggestedCommandsForTests();
    }
  });

  /** Let the calls made so far return. */
  async function callsReturn(): Promise<void> {
    if (vi.isFakeTimers()) await vi.advanceTimersByTimeAsync(0);
    else await new Promise((resolve) => setTimeout(resolve, 0));
  }

  it("sends a live shell tab as a native body, and a parked one without", async () => {
    const grid = await startGrid();
    try {
      const last = (): GridSnapshot => grid.applied[grid.applied.length - 1];
      expect(last().panes.map((p) => [p.kind, p.tabs[0].nativeBody])).toEqual([
        ["shell", true],
        ["claude-code", true],
      ]);
      setSessionParked(SHELL, true);
      await vi.waitFor(() => expect(last().panes[0].tabs[0].nativeBody).toBe(false));
      expect(last().panes[1].tabs[0].nativeBody).toBe(true);
      setSessionParked(SHELL, false);
      await vi.waitFor(() => expect(last().panes[0].tabs[0].nativeBody).toBe(true));
    } finally {
      grid.dispose();
    }
  });

  it("keeps each terminal's search result and scroll state until it leaves the grid", async () => {
    const grid = await startGrid();
    try {
      // Each pane's reads track its own session only.
      let agentRuns = 0;
      const stopWatching = createRoot((dispose) => {
        createEffect(() => {
          nativeSearchResult(AGENT);
          nativeScrolledUp(AGENT);
          agentRuns += 1;
        });
        return dispose;
      });
      expect(agentRuns).toBe(1);

      nativeGridSearch(SHELL, "make", 0);
      grid.emit({ type: "search-result", sessionId: SHELL, query: "make", total: 3, index: 0 });
      grid.emit({ type: "scroll-state", sessionId: SHELL, scrolledUp: true });
      expect(nativeSearchResult(SHELL)).toEqual({ total: 3, index: 0, query: "make" });
      expect(nativeScrolledUp(SHELL)).toBe(true);
      expect(nativeSearchResult(AGENT)).toBeNull();
      expect(nativeScrolledUp(AGENT)).toBe(false);
      expect(agentRuns).toBe(1);

      // No match; an index out of range, or not a count, is "none".
      nativeGridSearch(AGENT, "x", 0);
      grid.emit({ type: "search-result", sessionId: AGENT, query: "x", total: 0, index: -1 });
      expect(nativeSearchResult(AGENT)).toEqual({ total: 0, index: -1, query: "x" });
      grid.emit({ type: "search-result", sessionId: AGENT, query: "x", total: 2, index: 5 });
      expect(nativeSearchResult(AGENT)).toEqual({ total: 2, index: -1, query: "x" });
      grid.emit({ type: "search-result", sessionId: AGENT, query: "x", total: "x", index: 0 });
      expect(nativeSearchResult(AGENT)).toEqual({ total: 0, index: -1, query: "x" });
      expect(agentRuns).toBeGreaterThan(1);

      // Back at the bottom.
      grid.emit({ type: "scroll-state", sessionId: SHELL, scrolledUp: false });
      expect(nativeScrolledUp(SHELL)).toBe(false);

      // A session the grid does not draw: nothing is kept.
      grid.emit({ type: "search-result", sessionId: "raum-gone", query: "", total: 1, index: 0 });
      grid.emit({ type: "scroll-state", sessionId: "raum-gone", scrolledUp: true });
      expect(nativeSearchResult("raum-gone")).toBeNull();
      expect(nativeScrolledUp("raum-gone")).toBe(false);

      // Parked: the terminal goes, and so does what it reported; a late
      // event from it does not bring it back.
      grid.emit({ type: "scroll-state", sessionId: SHELL, scrolledUp: true });
      setSessionParked(SHELL, true);
      await vi.waitFor(() =>
        expect(grid.applied[grid.applied.length - 1].panes[0].tabs[0].nativeBody).toBe(false),
      );
      expect(nativeSearchResult(SHELL)).toBeNull();
      expect(nativeScrolledUp(SHELL)).toBe(false);
      grid.emit({ type: "search-result", sessionId: SHELL, query: "make", total: 9, index: 1 });
      expect(nativeSearchResult(SHELL)).toBeNull();
      expect(nativeSearchResult(AGENT)).toEqual({ total: 0, index: -1, query: "x" });

      // The grid going away takes the rest.
      stopWatching();
      grid.dispose();
      expect(nativeSearchResult(AGENT)).toBeNull();
    } finally {
      grid.dispose();
    }
  });

  it("searches and acts on one terminal, an empty query clearing the result at once", async () => {
    const grid = await startGrid();
    try {
      nativeGridSearch(SHELL, "make", 0);
      nativeGridSearch(SHELL, "make", 1);
      grid.emit({ type: "search-result", sessionId: SHELL, query: "make", total: 4, index: 1 });
      // The answer names the query it answers.
      expect(nativeSearchResult(SHELL)).toEqual({ total: 4, index: 1, query: "make" });
      nativeGridSearch(SHELL, "", 0);
      expect(nativeSearchResult(SHELL)).toBeNull();
      // The grid answers a clear with nothing found, and a recount for the
      // old query may still arrive: neither is a result.
      grid.emit({ type: "search-result", sessionId: SHELL, query: "", total: 0, index: -1 });
      grid.emit({ type: "search-result", sessionId: SHELL, query: "make", total: 4, index: 1 });
      expect(nativeSearchResult(SHELL)).toBeNull();
      // The next search counts again.
      nativeGridSearch(SHELL, "cargo", 0);
      grid.emit({ type: "search-result", sessionId: SHELL, query: "cargo", total: 2, index: 0 });
      expect(nativeSearchResult(SHELL)).toEqual({ total: 2, index: 0, query: "cargo" });
      nativeGridPerform(AGENT, "scroll-to-bottom");
      expect(grid.searches()).toEqual([
        [SHELL, "make", 0],
        [SHELL, "make", 1],
        [SHELL, "", 0],
        [SHELL, "cargo", 0],
      ]);
      expect(grid.calls.filter(([command]) => command === "native_grid_perform")).toEqual([
        ["native_grid_perform", { sessionId: AGENT, action: "scroll-to-bottom" }],
      ]);
    } finally {
      grid.dispose();
    }
  });

  it("takes only the answers to the search it sent last, by the query they name", async () => {
    const grid = await startGrid();
    try {
      nativeGridSearch(SHELL, "ab", 0);
      grid.emit({ type: "search-result", sessionId: SHELL, query: "ab", total: 6, index: 0 });
      expect(nativeSearchResult(SHELL)).toEqual({ total: 6, index: 0, query: "ab" });

      // The user typed on: "abc" goes out while a recount of "ab" is still
      // on its way, then "abc"'s own answer comes.
      nativeGridSearch(SHELL, "abc", 0);
      grid.emit({ type: "search-result", sessionId: SHELL, query: "ab", total: 7, index: 0 });
      expect(nativeSearchResult(SHELL)).toEqual({ total: 6, index: 0, query: "ab" });
      grid.emit({ type: "search-result", sessionId: SHELL, query: "abc", total: 2, index: 0 });
      expect(nativeSearchResult(SHELL)).toEqual({ total: 2, index: 0, query: "abc" });
      // Later recounts are "abc"'s; a late "ab" one stays dropped.
      grid.emit({ type: "search-result", sessionId: SHELL, query: "abc", total: 3, index: 1 });
      grid.emit({ type: "search-result", sessionId: SHELL, query: "ab", total: 9, index: 0 });
      expect(nativeSearchResult(SHELL)).toEqual({ total: 3, index: 1, query: "abc" });
      // Byte for byte: an answer for another spelling is not this search's.
      grid.emit({ type: "search-result", sessionId: SHELL, query: "ABC", total: 5, index: 0 });
      grid.emit({ type: "search-result", sessionId: SHELL, total: 5, index: 0 });
      expect(nativeSearchResult(SHELL)).toEqual({ total: 3, index: 1, query: "abc" });

      // A dock jump sent while a recount of the bar's search is on its way:
      // the recount is not the jump's.
      landOnNativeMatch(SHELL, "panic");
      grid.emit({ type: "search-result", sessionId: SHELL, query: "abc", total: 5, index: 1 });
      grid.emit({ type: "search-result", sessionId: SHELL, query: "panic", total: 1, index: 0 });
      expect(nativeSearchResult(SHELL)).toEqual({
        total: 1,
        index: 0,
        query: "panic",
        jump: expect.any(Number),
      });
    } finally {
      grid.dispose();
    }
  });

  it("stamps a native session's output recency from the backend's reports", async () => {
    upsertTerminal({
      session_id: AGENT,
      project_slug: "p",
      worktree_id: null,
      kind: "claude-code",
      created_unix: 0,
    });
    const grid = await startGrid();
    try {
      expect(lastOutputBySession().has(AGENT)).toBe(false);
      const before = Date.now();
      grid.emit({ type: "output-activity", sessionId: AGENT });
      expect(lastOutputBySession().get(AGENT)).toBeGreaterThanOrEqual(before);
      // Nothing for a session the store does not know, or no session.
      grid.emit({ type: "output-activity", sessionId: "raum-unknown" });
      grid.emit({ type: "output-activity" });
      expect([...lastOutputBySession().keys()]).toEqual([AGENT]);
    } finally {
      grid.dispose();
    }
  });

  it("routes a body right-click to its pane, and a header one to the tab menu", async () => {
    const grid = await startGrid();
    __resetTabMenuForTests();
    // The tab menu stands alone: no web header or tab is in the DOM.
    expect(grid.root.querySelector(".pane-header-tab")).toBeNull();
    const tabMenus: [string, string, number, number][] = [];
    const stopWatching = createRoot((dispose) => {
      createEffect(() => {
        const menu = tabMenu();
        if (menu) tabMenus.push([menu.cellId, menu.tabId, menu.x, menu.y]);
      });
      return dispose;
    });
    const bodyMenus: NativePaneContextMenuDetail[] = [];
    const onBody = (e: Event): void => {
      bodyMenus.push((e as CustomEvent<NativePaneContextMenuDetail>).detail);
    };
    window.addEventListener(NATIVE_PANE_CONTEXT_MENU_EVENT, onBody);
    try {
      grid.emit({
        type: "context-menu",
        area: "body",
        pane: "a",
        tab: "a1",
        x: 140,
        y: 260,
        hasSelection: true,
        link: "https://example.com/x",
      });
      grid.emit({ type: "context-menu", area: "body", pane: "b", tab: "b1", x: 900, y: 300 });
      expect(bodyMenus).toEqual([
        {
          paneId: "a",
          tabId: "a1",
          sessionId: SHELL,
          x: 140,
          y: 260,
          hasSelection: true,
          link: "https://example.com/x",
        },
        {
          paneId: "b",
          tabId: "b1",
          sessionId: AGENT,
          x: 900,
          y: 300,
          hasSelection: false,
          link: null,
        },
      ]);
      expect(tabMenus).toEqual([]);

      grid.emit({ type: "context-menu", area: "header", pane: "a", tab: "a1", x: 10, y: 20 });
      grid.emit({ type: "context-menu", area: "header", pane: "b", tab: "b1", x: 30, y: 40 });
      // Only tabs of layout panes have a menu (not a spotlight orphan).
      grid.emit({ type: "context-menu", area: "header", pane: "orphan:x", tab: "x", x: 1, y: 2 });
      grid.emit({ type: "context-menu", area: "header", pane: "a", tab: "gone", x: 1, y: 2 });
      expect(tabMenus).toEqual([
        ["a", "a1", 10, 20],
        ["b", "b1", 30, 40],
      ]);
      // Without a point there is nowhere to open a menu.
      grid.emit({ type: "context-menu", area: "body", pane: "a", tab: "a1" });
      expect(bodyMenus).toHaveLength(2);
    } finally {
      stopWatching();
      __resetTabMenuForTests();
      window.removeEventListener(NATIVE_PANE_CONTEXT_MENU_EVENT, onBody);
      grid.dispose();
    }
  });

  it("pastes files dropped on a pane into its session, quoted for its kind", async () => {
    upsertTerminal({
      session_id: SHELL,
      project_slug: null,
      worktree_id: null,
      kind: "shell",
      created_unix: 0,
    });
    upsertTerminal({
      session_id: AGENT,
      project_slug: null,
      worktree_id: null,
      kind: "claude-code",
      created_unix: 0,
    });
    const grid = await startGrid();
    const focusRequests: unknown[] = [];
    const onFocus = (e: Event): void => {
      focusRequests.push((e as CustomEvent).detail);
    };
    window.addEventListener("terminal-focus-requested", onFocus);
    try {
      const paths = ["/tmp/a file.png", "/tmp/b.txt"];
      grid.emit({ type: "file-drop", pane: "a", tab: "a1", paths });
      grid.emit({ type: "file-drop", pane: "b", tab: "b1", paths });
      // Nothing usable: no paths, a pane the grid does not show.
      grid.emit({ type: "file-drop", pane: "b", tab: "b1", paths: [] });
      grid.emit({ type: "file-drop", pane: "zz", tab: "b1", paths });
      expect(grid.calls.filter(([command]) => command === "terminal_paste_paths")).toEqual([
        ["terminal_paste_paths", { sessionId: SHELL, paths, mode: "shell" }],
        ["terminal_paste_paths", { sessionId: AGENT, paths, mode: "harness" }],
      ]);
      expect(focusRequests).toEqual([{ sessionId: SHELL }, { sessionId: AGENT }]);
    } finally {
      window.removeEventListener("terminal-focus-requested", onFocus);
      grid.dispose();
    }
  });

  it("pastes nothing dropped on a spotlight pane or while a modal dialog is open", async () => {
    upsertTerminal({
      session_id: AGENT,
      project_slug: null,
      worktree_id: null,
      kind: "claude-code",
      created_unix: 0,
    });
    const grid = await startGrid();
    const pastes = () => grid.calls.filter(([command]) => command === "terminal_paste_paths");
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    dialog.setAttribute("aria-modal", "true");
    try {
      setSpotlightMode("working");
      await vi.waitFor(() => expect(grid.applied.at(-1)?.panes[1]?.spotlight).toBe(true));
      const tile = grid.applied.at(-1)?.panes.find((pane) => pane.visible && pane.cellId === "b");
      expect(tile).toBeDefined();
      grid.emit({ type: "file-drop", pane: tile!.id, tab: "b1", paths: ["/tmp/x.png"] });
      expect(pastes()).toEqual([]);

      setSpotlightMode(null);
      await vi.waitFor(() => expect(grid.applied.at(-1)?.panes[1]?.spotlight).toBeUndefined());
      document.body.append(dialog);
      grid.emit({ type: "file-drop", pane: "b", tab: "b1", paths: ["/tmp/x.png"] });
      expect(pastes()).toEqual([]);

      dialog.remove();
      grid.emit({ type: "file-drop", pane: "b", tab: "b1", paths: ["/tmp/x.png"] });
      expect(pastes()).toEqual([
        ["terminal_paste_paths", { sessionId: AGENT, paths: ["/tmp/x.png"], mode: "harness" }],
      ]);
    } finally {
      dialog.remove();
      grid.dispose();
    }
  });

  it("lands a search jump on the newest match and clears its highlight after a while", async () => {
    const grid = await startGrid();
    try {
      vi.useFakeTimers();
      landOnNativeMatch(AGENT, "panic");
      expect(grid.searches()).toEqual([[AGENT, "panic", 0]]);
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 2, index: 0 });
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_CLEAR_MS - 1);
      expect(grid.searches()).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(grid.searches()).toEqual([
        [AGENT, "panic", 0],
        [AGENT, "", 0],
      ]);
      expect(nativeSearchResult(AGENT)).toBeNull();
      grid.emit({ type: "search-result", sessionId: AGENT, query: "", total: 0, index: -1 });
      expect(nativeSearchResult(AGENT)).toBeNull();
    } finally {
      vi.useRealTimers();
      grid.dispose();
    }
  });

  it("leaves a search the user starts during a jump alone", async () => {
    const grid = await startGrid();
    try {
      vi.useFakeTimers();
      landOnNativeMatch(AGENT, "panic");
      // The find bar opens on the pane and searches for itself.
      nativeGridSearch(AGENT, "warn", 0);
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_CLEAR_MS * 2);
      expect(grid.searches()).toEqual([
        [AGENT, "panic", 0],
        [AGENT, "warn", 0],
      ]);
    } finally {
      vi.useRealTimers();
      grid.dispose();
    }
  });

  it("lets an open find bar own the search a dock jump lands on", async () => {
    const grid = await startGrid();
    // The pane's find bar, wired as `terminal-pane.tsx` wires it.
    const view = render(() =>
      createComponent(PaneFindOverlay, {
        search: {
          run: (query, direction) => nativeGridSearch(AGENT, query, direction),
          result: () => nativeSearchResult(AGENT),
        },
        onClose: () => {},
      }),
    );
    const input = (): HTMLInputElement =>
      view.getByTestId("pane-find-overlay").querySelector("input") as HTMLInputElement;
    const count = (): string =>
      view.getByTestId("pane-find-overlay").querySelector("span.tabular-nums")?.textContent ?? "";
    try {
      vi.useFakeTimers();
      fireEvent.input(input(), { target: { value: "warn" } });
      await vi.advanceTimersByTimeAsync(200);
      grid.emit({ type: "search-result", sessionId: AGENT, query: "warn", total: 4, index: 0 });
      expect(count()).toBe("1/4");

      // A dock jump into the pane: its search runs, its answer is not shown
      // under the bar's query, and the bar takes the query over.
      landOnNativeMatch(AGENT, "panic");
      expect(count()).toBe("1/4");
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 2, index: 0 });
      await callsReturn();
      expect(nativeSearchResult(AGENT)).toEqual({
        total: 2,
        index: 0,
        query: "panic",
        jump: expect.any(Number),
      });
      expect(input().value).toBe("panic");
      // The bar searched it as its own; the answer is for its query now.
      expect(count()).toBe("1/2");
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 2, index: 0 });
      await callsReturn();
      expect(nativeSearchResult(AGENT)).toEqual({ total: 2, index: 0, query: "panic" });
      expect(count()).toBe("1/2");

      // The bar owns it now: nothing clears it on a timer.
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_CLEAR_MS * 2);
      expect(grid.searches()).toEqual([
        [AGENT, "warn", 0],
        [AGENT, "panic", 0],
        [AGENT, "panic", 0],
      ]);
      expect(count()).toBe("1/2");

      // Closing the bar ends its search, as always.
      view.unmount();
      expect(grid.searches().at(-1)).toEqual([AGENT, "", 0]);
    } finally {
      vi.useRealTimers();
      view.unmount();
      grid.dispose();
    }
  });

  it("leaves a dock jump alone when the find bar opens after it", async () => {
    const grid = await startGrid();
    vi.useFakeTimers();
    landOnNativeMatch(AGENT, "panic");
    grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 2, index: 0 });
    await callsReturn();
    // ⌘F while the jump's highlight still shows.
    const view = render(() =>
      createComponent(PaneFindOverlay, {
        search: {
          run: (query, direction) => nativeGridSearch(AGENT, query, direction),
          result: () => nativeSearchResult(AGENT),
        },
        onClose: () => {},
      }),
    );
    try {
      await vi.advanceTimersByTimeAsync(200);
      const input = view.getByTestId("pane-find-overlay").querySelector("input");
      // The bar starts empty and does not search the jump's query.
      expect(input?.value).toBe("");
      expect(grid.searches()).toEqual([[AGENT, "panic", 0]]);
      // A recount of the jump's search does not make it the bar's either.
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 3, index: 0 });
      await vi.advanceTimersByTimeAsync(200);
      expect(input?.value).toBe("");
      // The jump ends on its own timer, as without the bar.
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_CLEAR_MS);
      expect(grid.searches()).toEqual([
        [AGENT, "panic", 0],
        [AGENT, "", 0],
      ]);
      // Closing a bar that searched nothing sends nothing.
      view.unmount();
      expect(grid.searches()).toHaveLength(2);
    } finally {
      vi.useRealTimers();
      view.unmount();
      grid.dispose();
    }
  });

  it("searches once more when a jump's first search finds nothing", async () => {
    const grid = await startGrid();
    try {
      vi.useFakeTimers();
      landOnNativeMatch(AGENT, "panic");
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 0, index: -1 });
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_RETRY_MS);
      expect(grid.searches()).toEqual([
        [AGENT, "panic", 0],
        [AGENT, "panic", 0],
      ]);
      // Only once.
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 0, index: -1 });
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_RETRY_MS);
      expect(grid.searches()).toHaveLength(2);
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_CLEAR_MS);
      expect(grid.searches()[2]).toEqual([AGENT, "", 0]);
    } finally {
      vi.useRealTimers();
      grid.dispose();
    }
  });

  it("waits for a parked session to be drawn natively, then gives its seed a moment", async () => {
    const grid = await startGrid();
    const last = (): GridSnapshot => grid.applied[grid.applied.length - 1];
    try {
      setSessionParked(AGENT, true);
      await vi.waitFor(() => expect(last().panes[1].tabs[0].nativeBody).toBe(false));
      vi.useFakeTimers();
      landOnNativeMatch(AGENT, "panic");
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_WAIT_MS / 2);
      expect(grid.searches()).toEqual([]);
      // Shown again: the grid draws it once the next snapshot applied.
      setSessionParked(AGENT, false);
      await vi.advanceTimersByTimeAsync(200);
      expect(last().panes[1].tabs[0].nativeBody).toBe(true);
      expect(grid.searches()).toEqual([]);
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_SEED_MS);
      expect(grid.searches()).toEqual([[AGENT, "panic", 0]]);
    } finally {
      vi.useRealTimers();
      grid.dispose();
    }
  });

  it("keeps a terminal the grid could not build as failed until it is built or leaves", async () => {
    const grid = await startGrid();
    const last = (): GridSnapshot => grid.applied[grid.applied.length - 1];
    try {
      const failed = (extra: Record<string, unknown>) =>
        grid.emit({ type: "terminal-surface", sessionId: AGENT, state: "failed", ...extra });
      failed({ attempt: 1, retryInMs: 500, reason: "unknown", detail: null });
      expect(nativeSurfaceFailure(AGENT)).toEqual({
        attempt: 1,
        retryInMs: 500,
        reason: "unknown",
        detail: null,
      });
      // The same attempt again once Ghostty's log named the cause: the latest.
      failed({ attempt: 1, retryInMs: 500, reason: "out-of-memory", detail: "OutOfMemory" });
      expect(nativeSurfaceFailure(AGENT)).toMatchObject({
        reason: "out-of-memory",
        detail: "OutOfMemory",
      });
      failed({ attempt: 2, retryInMs: 1000, reason: "display-asleep", detail: "OutOfMemory" });
      expect(nativeSurfaceFailure(AGENT)?.reason).toBe("display-asleep");
      // A reason this web does not know reads as unknown.
      failed({ attempt: 3, retryInMs: 2000, reason: "gpu-lost", detail: null });
      expect(nativeSurfaceFailure(AGENT)?.reason).toBe("unknown");
      grid.emit({ type: "terminal-surface", sessionId: AGENT, state: "ready" });
      expect(nativeSurfaceFailure(AGENT)).toBeNull();

      // A pane parked while it failed: the grid says nothing more, the web
      // drops it.
      failed({ attempt: 2, retryInMs: 1000, reason: "unknown", detail: null });
      expect(nativeSurfaceFailure(AGENT)?.attempt).toBe(2);
      setSessionParked(AGENT, true);
      await vi.waitFor(() => expect(last().panes[1].tabs[0].nativeBody).toBe(false));
      expect(nativeSurfaceFailure(AGENT)).toBeNull();
      // And one about a session the grid does not draw is not kept.
      failed({ attempt: 3, retryInMs: 2000, reason: "unknown", detail: null });
      expect(nativeSurfaceFailure(AGENT)).toBeNull();
    } finally {
      grid.dispose();
    }
  });

  it("runs a find box's search again when its parked session is drawn again", async () => {
    const grid = await startGrid();
    const last = (): GridSnapshot => grid.applied[grid.applied.length - 1];
    try {
      nativeGridSearch(AGENT, "panic", 0);
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 2, index: 1 });
      expect(nativeSearchResult(AGENT)?.total).toBe(2);

      setSessionParked(AGENT, true);
      await vi.waitFor(() => expect(last().panes[1].tabs[0].nativeBody).toBe(false));
      expect(nativeSearchResult(AGENT)).toBeNull();
      vi.useFakeTimers();
      setSessionParked(AGENT, false);
      await vi.advanceTimersByTimeAsync(200);
      expect(last().panes[1].tabs[0].nativeBody).toBe(true);
      expect(grid.searches()).toEqual([[AGENT, "panic", 0]]);
      // The recreated terminal had its moment to be seeded: the same search.
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_SEED_MS);
      expect(grid.searches()).toEqual([
        [AGENT, "panic", 0],
        [AGENT, "panic", 0],
      ]);
      grid.emit({ type: "search-result", sessionId: AGENT, query: "panic", total: 3, index: 2 });
      expect(nativeSearchResult(AGENT)).toMatchObject({ query: "panic", total: 3, index: 2 });

      // A box closed while its pane was parked asks for nothing on return.
      setSessionParked(AGENT, true);
      await vi.advanceTimersByTimeAsync(200);
      nativeGridSearch(AGENT, "", 0);
      setSessionParked(AGENT, false);
      await vi.advanceTimersByTimeAsync(200 + SEARCH_JUMP_SEED_MS);
      expect(grid.searches().at(-1)).toEqual([AGENT, "", 0]);
    } finally {
      vi.useRealTimers();
      grid.dispose();
    }
  });

  it("ends a jump without a clear when its terminal leaves the grid", async () => {
    const grid = await startGrid();
    const last = (): GridSnapshot => grid.applied[grid.applied.length - 1];
    try {
      vi.useFakeTimers();
      landOnNativeMatch(AGENT, "panic");
      setSessionParked(AGENT, true);
      await vi.advanceTimersByTimeAsync(200);
      expect(last().panes[1].tabs[0].nativeBody).toBe(false);
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_CLEAR_MS);
      expect(grid.searches()).toEqual([[AGENT, "panic", 0]]);
    } finally {
      vi.useRealTimers();
      grid.dispose();
    }
  });

  describe("broadcast from native terminals", () => {
    /** Live harness sessions `raum-<id>1` in project `p`, as broadcast sees them. */
    function harnesses(...ids: string[]): void {
      for (const id of ids) {
        upsertTerminal({
          session_id: `raum-${id}1`,
          project_slug: "p",
          worktree_id: null,
          kind: "claude-code",
          created_unix: 0,
        });
      }
    }

    function broadcast(members: string[] | null): void {
      setBroadcastScope("manual");
      setBroadcastMembers((members ?? []).map((id) => `raum-${id}1`));
      setBroadcastActive(members !== null);
    }

    const b64 = (text: string): string =>
      btoa(String.fromCharCode(...new TextEncoder().encode(text)));

    const mirrors = (grid: Grid): unknown[] =>
      grid.calls
        .filter(([command]) => command === "native_grid_set_input_mirror")
        .map(([, args]) => (args as { sessionIds: string[] }).sessionIds);

    const sentKeys = (grid: Grid): [string, string][] =>
      grid.calls
        .filter(([command]) => command === "terminal_send_keys")
        .map(([, args]) => {
          const a = args as { sessionId: string; keys: string };
          return [a.sessionId, a.keys];
        });

    const AGENTS = { a: "claude-code", b: "claude-code", c: "codex" } as const;

    afterEach(() => {
      __resetBroadcastStoreForTests();
    });

    it("names the native sessions broadcast mirrors, once per change", async () => {
      // `d` is a member without a native terminal (another project).
      harnesses("a", "b", "c", "d");
      const grid = await startGrid({ ...AGENTS });
      const last = (): GridSnapshot => grid.applied[grid.applied.length - 1];
      try {
        // Broadcast off: nothing to mirror — said once at the start, because
        // the backend outlives a webview reload and may still mirror the old
        // page's members.
        expect(mirrors(grid)).toEqual([[]]);
        broadcast(["c", "a", "d"]);
        await vi.waitFor(() => expect(mirrors(grid)).toEqual([[], ["raum-a1", "raum-c1"]]));
        // The same set again: no call.
        broadcast(["a", "c", "d"]);
        // A member leaves; a pane leaves the grid (parked).
        broadcast(["a", "b", "c"]);
        await vi.waitFor(() => expect(mirrors(grid)).toHaveLength(3));
        setSessionParked("raum-c1", true);
        await vi.waitFor(() => expect(last().panes[2].tabs[0].nativeBody).toBe(false));
        await vi.waitFor(() => expect(mirrors(grid)).toHaveLength(4));
        broadcast(null);
        await vi.waitFor(() => expect(mirrors(grid)).toHaveLength(5));
        expect(mirrors(grid)).toEqual([
          [],
          ["raum-a1", "raum-c1"],
          ["raum-a1", "raum-b1", "raum-c1"],
          ["raum-a1", "raum-b1"],
          [],
        ]);
        // Broadcast is off: the grid going away has nothing to undo.
        grid.dispose();
        expect(mirrors(grid)).toHaveLength(5);
      } finally {
        setSessionParked("raum-c1", false);
        grid.dispose();
      }
    });

    it("turns the mirror off when the grid goes away", async () => {
      harnesses("a", "b");
      const grid = await startGrid({ a: "claude-code", b: "claude-code" });
      broadcast(["a", "b"]);
      await vi.waitFor(() => expect(mirrors(grid)).toEqual([[], ["raum-a1", "raum-b1"]]));
      grid.dispose();
      expect(mirrors(grid)).toEqual([[], ["raum-a1", "raum-b1"], []]);
    });

    it("names the members once when the grid starts, so a reload ends a stale mirror", async () => {
      // A reload: the page comes back with broadcast already on.
      harnesses("a", "b");
      broadcast(["a", "b"]);
      const grid = await startGrid({ a: "claude-code", b: "claude-code" });
      try {
        await vi.waitFor(() => expect(mirrors(grid).at(-1)).toEqual(["raum-a1", "raum-b1"]));
        // Before the grid draws them the set is empty, and says so: whatever
        // the backend still mirrored for the old page stops at once.
        expect(mirrors(grid)[0]).toEqual([]);
      } finally {
        grid.dispose();
      }
    });

    it("sends what is typed into a native terminal to every other member", async () => {
      harnesses("a", "b", "c", "d");
      const grid = await startGrid({ ...AGENTS });
      try {
        broadcast(["a", "b", "d"]);
        grid.emit({ type: "input", sessionId: "raum-a1", base64: b64("ls -la\r") });
        // Not back to the source (Rust wrote it there), not to `c` (no member);
        // `d` gets it although it has no native terminal.
        expect(sentKeys(grid)).toEqual([
          ["raum-b1", "ls -la\r"],
          ["raum-d1", "ls -la\r"],
        ]);
      } finally {
        grid.dispose();
      }
    });

    it("sends a complete bracketed paste before a following key for each recipient", async () => {
      harnesses("a", "b", "c");
      const grid = await startGrid({ ...AGENTS });
      const current = vi.mocked(invoke).getMockImplementation()!;
      let release!: () => void;
      const pending = new Promise<void>((resolve) => {
        release = resolve;
      });
      vi.mocked(invoke).mockImplementation((command, args) => {
        const result = current(command, args);
        const input = args as { sessionId?: string; keys?: string } | undefined;
        return command === "terminal_send_keys" &&
          input?.sessionId === "raum-b1" &&
          input.keys?.startsWith("\x1b[200~")
          ? pending
          : result;
      });
      try {
        broadcast(["a", "b", "c"]);
        const emit = (keys: string) =>
          grid.emit({ type: "input", sessionId: "raum-a1", base64: b64(keys) });
        emit("\x1b[200~");
        emit("line 1\nline 2\x03\x1b[I");
        expect(sentKeys(grid)).toEqual([]);
        emit("\x1b[201~");
        emit("\r");
        const paste = "\x1b[200~line 1\nline 2\x03\x1b[I\x1b[201~";
        await vi.waitFor(() =>
          expect(sentKeys(grid)).toEqual([
            ["raum-b1", paste],
            ["raum-c1", paste],
            ["raum-c1", "\r"],
          ]),
        );
        release();
        await vi.waitFor(() => expect(sentKeys(grid).at(-1)).toEqual(["raum-b1", "\r"]));
      } finally {
        release();
        grid.dispose();
      }
    });

    it("mirrors nothing while broadcast is off or from a non-member", async () => {
      harnesses("a", "b", "c");
      const grid = await startGrid({ ...AGENTS });
      try {
        grid.emit({ type: "input", sessionId: "raum-a1", base64: b64("x") });
        broadcast(["a", "b"]);
        grid.emit({ type: "input", sessionId: "raum-c1", base64: b64("y") });
        grid.emit({ type: "input", sessionId: "raum-a1", base64: "" });
        grid.emit({ type: "input", sessionId: "raum-a1", base64: "%%%" });
        grid.emit({ type: "input", base64: b64("z") });
        expect(sentKeys(grid)).toEqual([]);
      } finally {
        grid.dispose();
      }
    });

    it("does not mirror the terminal's own replies, only what was typed", async () => {
      harnesses("a", "b");
      const grid = await startGrid({ a: "claude-code", b: "claude-code" });
      try {
        broadcast(["a", "b"]);
        // Focusing the pane: a focus report only.
        grid.emit({ type: "input", sessionId: "raum-a1", base64: b64("\x1b[I") });
        // An answer to the program's query, then the user's typing.
        grid.emit({ type: "input", sessionId: "raum-a1", base64: b64("\x1b[12;40Ryes\r") });
        expect(sentKeys(grid)).toEqual([["raum-b1", "yes\r"]]);
      } finally {
        grid.dispose();
      }
    });

    it("keeps a character split across two events whole, and does not echo", async () => {
      harnesses("a", "b");
      const grid = await startGrid({ a: "claude-code", b: "claude-code" });
      try {
        broadcast(["a", "b"]);
        const bytes = new TextEncoder().encode("é");
        grid.emit({
          type: "input",
          sessionId: "raum-a1",
          base64: btoa(String.fromCharCode(bytes[0])),
        });
        expect(sentKeys(grid)).toEqual([]);
        grid.emit({
          type: "input",
          sessionId: "raum-a1",
          base64: btoa(String.fromCharCode(bytes[1])),
        });
        expect(sentKeys(grid)).toEqual([["raum-b1", "é"]]);
        // `b` got it through tmux, so no `input` comes back from it: one
        // event in, one send out, and nothing ever goes to the source.
        expect(sentKeys(grid).some(([sessionId]) => sessionId === "raum-a1")).toBe(false);
      } finally {
        grid.dispose();
      }
    });
  });

  it("gives a jump up when its session is never drawn natively", async () => {
    const grid = await startGrid();
    try {
      vi.useFakeTimers();
      landOnNativeMatch("raum-elsewhere", "panic");
      await vi.advanceTimersByTimeAsync(SEARCH_JUMP_WAIT_MS + SEARCH_JUMP_CLEAR_MS);
      expect(grid.searches()).toEqual([]);
    } finally {
      vi.useRealTimers();
      grid.dispose();
    }
  });
});

describe("stripTerminalReplies", () => {
  const ESC = "\x1b";
  it.each([
    ["focus in", `${ESC}[I`],
    ["focus out", `${ESC}[O`],
    ["primary device attributes", `${ESC}[?62;22;52c`],
    ["secondary device attributes", `${ESC}[>1;10;0c`],
    ["status report", `${ESC}[0n`],
    ["DEC status report", `${ESC}[?10n`],
    ["cursor position report", `${ESC}[24;80R`],
    ["DEC cursor position report", `${ESC}[?24;80;1R`],
    ["mode report", `${ESC}[?2026;2$y`],
    ["kitty keyboard flags", `${ESC}[?31u`],
    ["window size report", `${ESC}[8;50;200t`],
    ["window state report", `${ESC}[1t`],
    ["in-band size report (mode 2048)", `${ESC}[48;50;200;1100;1800t`],
    ["graphics settings reply", `${ESC}[?2;0;1600;1200S`],
    ["modifier keys reply", `${ESC}[>4;2m`],
    ["foreground colour reply (BEL)", `${ESC}]10;rgb:ffff/ffff/ffff\x07`],
    ["background colour reply (ST)", `${ESC}]11;rgb:1414/1414/1818${ESC}\\`],
    ["palette reply", `${ESC}]4;1;rgb:cdcd/0000/0000\x07`],
    ["clipboard reply (OSC 52)", `${ESC}]52;c;aGk=\x07`],
    ["kitty colour reply (OSC 21)", `${ESC}]21;foreground=rgb:ff/ff/ff${ESC}\\`],
    ["title report", `${ESC}]lraum${ESC}\\`],
    ["XTVERSION reply", `${ESC}P>|ghostty 1.3.1${ESC}\\`],
    ["XTGETTCAP reply", `${ESC}P1+r544e=787465726d${ESC}\\`],
    ["XTGETTCAP refusal", `${ESC}P0+r${ESC}\\`],
    ["DECRQSS reply", `${ESC}P1$r0;1m${ESC}\\`],
    ["kitty graphics reply", `${ESC}_Gi=31;OK${ESC}\\`],
    ["SGR mouse press", `${ESC}[<0;12;7M`],
    ["SGR mouse release", `${ESC}[<0;12;7m`],
    ["X10 mouse report", `${ESC}[M #!`],
  ])("drops a %s", (_name, reply) => {
    expect(stripTerminalReplies(reply)).toBe("");
    // From a chunk with typing around it, only the reply goes.
    expect(stripTerminalReplies(`ls${reply} -la\r`)).toBe("ls -la\r");
  });

  it.each([
    ["plain text", "git status\r"],
    ["arrows and Home/End", `${ESC}[A${ESC}[B${ESC}[C${ESC}[D${ESC}[H${ESC}[F`],
    ["SS3 function keys", `${ESC}OP${ESC}OQ${ESC}OR${ESC}OS`],
    ["tilde keys", `${ESC}[3~${ESC}[5~${ESC}[15;5~`],
    ["modified arrows", `${ESC}[1;5C${ESC}[1;3D`],
    ["kitty keys", `${ESC}[97;5u${ESC}[13;2u`],
    ["kitty key events and keypad", `${ESC}[97;1:3u${ESC}[57399u${ESC}[1;2:1P`],
    ["modified F1–F4", `${ESC}[1;2P${ESC}[1;5Q${ESC}[1;2S`],
    ["Alt chords", `${ESC}b${ESC}f${ESC}\x7f`],
    ["Alt chords that open a sequence", `${ESC}P${ESC}_${ESC}]${ESC}\\${ESC}t`],
    ["Escape and Shift+Enter", `${ESC}${ESC}\r`],
    ["a bracketed paste", `${ESC}[200~some text${ESC}[201~`],
    ["a bracketed paste that looks like a reply", `${ESC}[200~]52;c;aGk= P>|x 48;1;2t${ESC}[201~`],
  ])("keeps %s", (_name, keys) => {
    expect(stripTerminalReplies(keys)).toBe(keys);
  });

  it("drops several replies in one chunk and keeps the typing in order", () => {
    expect(stripTerminalReplies(`${ESC}[O${ESC}[?62c${ESC}[<35;1;1My${ESC}[Ie${ESC}[0ns`)).toBe(
      "yes",
    );
  });
});

/** All four corners, as a browser expands `border-radius` (jsdom does not). */
function rounded(radius: string): Partial<CSSStyleDeclaration> {
  return {
    borderTopLeftRadius: radius,
    borderTopRightRadius: radius,
    borderBottomRightRadius: radius,
    borderBottomLeftRadius: radius,
  };
}

/** `findGridOverlays`, its holes without their ids (each hole's ninth
 *  number), which count up across the whole test run. */
function overlaysAt(root: HTMLElement, area: Parameters<typeof findGridOverlays>[1]) {
  const found = findGridOverlays(root, area);
  return { ...found, holes: found.holes.filter((_, i) => i % 9 !== 8) };
}

describe("findGridOverlays", () => {
  const original = Object.getOwnPropertyDescriptor(document, "elementFromPoint");

  afterEach(() => {
    document.body.innerHTML = "";
    if (original) Object.defineProperty(document, "elementFromPoint", original);
    else delete (document as { elementFromPoint?: unknown }).elementFromPoint;
    vi.restoreAllMocks();
  });

  function el(parent: Element, className = "", style: Partial<CSSStyleDeclaration> = {}) {
    const node = document.createElement("div");
    if (className) node.className = className;
    node.style.opacity = "1";
    Object.assign(node.style, style);
    parent.appendChild(node);
    return node;
  }

  function at(node: Element, left: number, top: number, width: number, height: number): void {
    vi.spyOn(node, "getBoundingClientRect").mockReturnValue({
      left,
      top,
      right: left + width,
      bottom: top + height,
      width,
      height,
      x: left,
      y: top,
      toJSON: () => ({}),
    } as DOMRect);
  }

  /** A grid root holding one pane body as `terminal-pane.tsx` builds it:
   *  the pane's shell, its terminal place and, next to it, an opaque find bar
   *  at (50, 0) 100 × 40. The shell paints the pane's sheet. */
  function pane() {
    document.body.style.opacity = "1";
    const root = el(document.body);
    const body = el(root, "terminal-surface-body");
    const shell = el(body, "terminal-pane-shell", { backgroundColor: "rgb(20, 20, 24)" });
    const host = el(shell);
    host.setAttribute("data-terminal-host", "");
    const bar = el(shell, "", { backgroundColor: "rgb(30, 30, 30)" });
    at(bar, 50, 0, 100, 40);
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) => (x >= 50 && x < 150 && y < 40 ? bar : host),
    });
    return root;
  }

  const AREA = { left: 0, top: 0, right: 300, bottom: 200 };

  it("cuts out an overlay of a pane, next to its terminal place, not the pane's sheet", () => {
    expect(overlaysAt(pane(), AREA)).toEqual({
      holes: [50, 0, 101, 41, 0, 0, 0, 0],
      veils: [],
    });
  });

  it("cuts out the grid's own overlays (the review picker), not the frames that hold them", () => {
    document.body.style.opacity = "1";
    const root = el(document.body);
    const layer = el(root, "pane-overlay-layer");
    const frame = el(layer, "leaf-frame pane-overlay-frame");
    const picker = el(frame, "review-picker-overlay", { backgroundColor: "rgb(20, 20, 24)" });
    at(picker, 40, 20, 120, 80);
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) =>
        x >= 40 && x < 160 && y >= 20 && y < 100 ? picker : x < 200 ? frame : root,
    });

    expect(overlaysAt(root, AREA)).toEqual({
      holes: [40, 20, 121, 81, 0, 0, 0, 0],
      veils: [],
    });
  });

  it("cuts out the part of a sidebar tooltip that crosses into the grid between sample rows", () => {
    const root = el(document.body);
    const tooltip = el(document.body, "", { backgroundColor: "rgb(30, 30, 30)" });
    tooltip.dataset.slot = "tooltip-content";
    at(tooltip, 185, 60, 85, 25);
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) => (x >= 185 && x < 270 && y >= 60 && y < 85 ? tooltip : root),
    });

    expect(overlaysAt(root, { left: 250, top: 50, right: 550, bottom: 250 })).toEqual({
      holes: [0, 10, 21, 26, 0, 0, 0, 0],
      veils: [],
    });
  });

  it("cuts out a tooltip from the first frame of its entrance, not a closing one", () => {
    const root = el(document.body);
    const positioner = el(document.body);
    positioner.setAttribute("data-popper-positioner", "");
    const tooltip = el(positioner, "", { backgroundColor: "rgb(30, 30, 30)", opacity: "0" });
    tooltip.dataset.slot = "tooltip-content";
    at(tooltip, 40, 20, 80, 24);
    tooltip.getAnimations = () =>
      [
        { playState: "running", effect: { getComputedTiming: () => ({ endTime: 150 }) } },
      ] as unknown as Animation[];
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) => (x >= 40 && x < 120 && y >= 20 && y < 44 ? tooltip : root),
    });

    expect(overlaysAt(root, AREA)).toEqual({
      holes: [40, 20, 81, 25, 0, 0, 0, 0],
      veils: [],
      settling: true,
    });

    tooltip.setAttribute("data-closed", "");
    expect(overlaysAt(root, AREA)).toEqual({ holes: [], veils: [], settling: true });
  });

  it("tints a fading backdrop from its first frame and drops it when it starts closing", () => {
    const root = el(document.body);
    const scrim = el(document.body, "", { backgroundColor: "rgba(0, 0, 0, 0.7)", opacity: "0" });
    scrim.setAttribute("data-expanded", "");
    at(scrim, 0, 0, 300, 200);
    const fading = [
      { playState: "running", effect: { getComputedTiming: () => ({ endTime: 150 }) } },
    ] as unknown as Animation[];
    scrim.getAnimations = () => fading;
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: () => scrim,
    });

    // Fading in: there at once, marked as fading.
    const tinted = { holes: [], veils: [0, 0, 301, 201, 0, 0, 0, 0.7, 1] };
    expect(overlaysAt(root, AREA)).toEqual({ ...tinted, settling: true });

    // Open: still marked, so the grid fades it out when it goes.
    scrim.style.opacity = "1";
    scrim.getAnimations = () => [];
    expect(overlaysAt(root, AREA)).toEqual(tinted);

    // Fading out: gone with the first frame.
    scrim.removeAttribute("data-expanded");
    scrim.setAttribute("data-closed", "");
    scrim.style.opacity = "0.9";
    scrim.getAnimations = () => fading;
    expect(overlaysAt(root, AREA)).toEqual({ holes: [], veils: [], settling: true });
  });

  it("keeps a dialog cut out when a portaled dropdown disables its pointer events", () => {
    const root = el(document.body);
    const scrim = el(document.body, "", { backgroundColor: "rgba(0, 0, 0, 0.7)" });
    at(scrim, 0, 0, 300, 200);
    const dialog = el(document.body, "", {
      pointerEvents: "none",
      backgroundColor: "rgb(24, 24, 32)",
    });
    dialog.setAttribute("role", "dialog");
    at(dialog, 50, 20, 200, 150);
    const menu = el(document.body, "", { backgroundColor: "rgb(30, 30, 40)" });
    menu.setAttribute("role", "menu");
    at(menu, 130, 100, 120, 80);

    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) => (x >= 130 && x < 250 && y >= 100 && y < 180 ? menu : scrim),
    });

    expect(overlaysAt(root, AREA)).toEqual({
      holes: [130, 100, 121, 81, 0, 0, 0, 0, 50, 20, 201, 151, 0, 0, 0, 0],
      veils: [0, 0, 301, 201, 0, 0, 0, 0.7, 0],
    });

    dialog.style.opacity = "0";
    expect(overlaysAt(root, AREA).holes).toEqual([130, 100, 121, 81, 0, 0, 0, 0]);
  });

  it("rounds a cut-out like its element, except corners the grid's edge cuts off", () => {
    const root = el(document.body);
    // A toast portaled outside the grid, its top above the grid's top edge.
    const toast = el(document.body, "", {
      backgroundColor: "rgb(30, 30, 30)",
      ...rounded("12px"),
    });
    at(toast, 100, -40, 180, 120);
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) => (x >= 100 && x < 280 && y < 80 ? toast : root),
    });

    expect(overlaysAt(root, AREA).holes).toEqual([100, 0, 181, 81, 0, 0, 12, 12]);

    at(toast, 100, 20, 180, 120);
    expect(overlaysAt(root, AREA).holes).toEqual([100, 20, 181, 121, 12, 12, 12, 12]);
  });

  /** Two opaque panels portaled over the grid: `a` at (20, 20) and `b` at
   *  (160, 20), each 100 × 60, inside a positioner as Kobalte renders them. */
  function twoPanels() {
    const root = el(document.body);
    const panels = [20, 160].map((left) => {
      const positioner = el(document.body);
      positioner.setAttribute("data-popper-positioner", "");
      const panel = el(positioner, "", { backgroundColor: "rgb(30, 30, 30)" });
      at(panel, left, 20, 100, 60);
      return panel;
    });
    const [a, b] = panels;
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) =>
        y >= 20 && y < 80 ? (x >= 20 && x < 120 ? a : x >= 160 && x < 260 ? b : root) : root,
    });
    return { root, a, b };
  }

  it("names each overlay, the same from scan to scan", () => {
    const { root } = twoPanels();
    const ids = (holes: number[]) => holes.filter((_, i) => i % 9 === 8);
    const first = ids(findGridOverlays(root, AREA).holes);
    expect(first).toHaveLength(2);
    expect(first[0]).not.toBe(first[1]);
    expect(first.every((id) => id >= 1)).toBe(true);
    expect(ids(findGridOverlays(root, AREA).holes)).toEqual(first);
  });

  it("gives a closing overlay's place back at once, so the grid can fade over it", () => {
    const { root, a, b } = twoPanels();
    a.setAttribute("data-closed", "");
    expect(overlaysAt(root, AREA).holes).toEqual([160, 20, 101, 61, 0, 0, 0, 0]);
    // A toast on its way out, as sonner marks it.
    b.setAttribute("data-removed", "true");
    expect(overlaysAt(root, AREA).holes).toEqual([]);
    b.setAttribute("data-removed", "false");
    expect(overlaysAt(root, AREA).holes).toEqual([160, 20, 101, 61, 0, 0, 0, 0]);
  });

  it("keeps a dialog cut out whose closed menu trigger was hit", () => {
    const root = el(document.body);
    const dialog = el(document.body, "", { backgroundColor: "rgb(24, 24, 32)" });
    dialog.setAttribute("role", "dialog");
    at(dialog, 50, 20, 200, 150);
    // Kobalte marks a closed trigger `data-closed` too.
    const trigger = el(dialog, "", { backgroundColor: "rgb(40, 40, 48)" });
    trigger.setAttribute("data-closed", "");
    at(trigger, 60, 30, 80, 20);
    Object.defineProperty(document, "elementFromPoint", {
      configurable: true,
      value: (x: number, y: number) =>
        x >= 60 && x < 140 && y >= 30 && y < 50
          ? trigger
          : x >= 50 && x < 250 && y >= 20 && y < 170
            ? dialog
            : root,
    });
    expect(overlaysAt(root, AREA).holes).toEqual([50, 20, 201, 151, 0, 0, 0, 0]);
  });
});

describe("cornerRadii", () => {
  function box(style: Partial<CSSStyleDeclaration>): [Element, CSSStyleDeclaration] {
    const node = document.createElement("div");
    Object.assign(node.style, style);
    return [node, node.style];
  }

  it("reads each corner, and a percentage of the box", () => {
    const [node, style] = box({
      borderTopLeftRadius: "8px",
      borderTopRightRadius: "0px",
      borderBottomRightRadius: "10%",
      borderBottomLeftRadius: "",
    });
    expect(cornerRadii(node, style, { width: 200, height: 100 })).toEqual([8, 0, 10, 0]);
  });

  it("takes an elliptical corner's smaller radius", () => {
    const [node, style] = box({ borderTopLeftRadius: "12px 6px" });
    expect(cornerRadii(node, style, { width: 200, height: 100 })[0]).toBe(6);
  });

  it("shrinks radii that would overlap, as CSS does for a pill", () => {
    const [node, style] = box(rounded("9999px"));
    expect(cornerRadii(node, style, { width: 80, height: 20 })).toEqual([10, 10, 10, 10]);
  });
});
