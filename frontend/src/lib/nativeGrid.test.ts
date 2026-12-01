import { createRoot } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => undefined),
}));

import { invoke } from "@tauri-apps/api/core";
import { clearReviewPicker } from "../components/terminal-grid/review-picker-store";
import { startReview } from "../components/terminal-grid/review-spawn";
import {
  LAYOUT_UNIT,
  __resetRuntimeLayoutForTests,
  canUndoLayout,
  focusedPaneId,
  runtimeLayoutStore,
  setFocusedPaneId,
  setRuntimeLayout,
  type CellTab,
  type RuntimeCell,
} from "../stores/runtimeLayoutStore";
import { leaf, split } from "./layoutTree";
import {
  DROP_WAIT_MS,
  FALLBACK_THEME,
  FULL_RECT,
  buildGridSnapshot,
  collectGridPanes,
  createGridDragHandler,
  decideAnimate,
  detachTab,
  dividerKey,
  dragHoverPreview,
  dropPane,
  gridDividers,
  gridDrag,
  motionKey,
  moveTab,
  moveTabToPane,
  over,
  parseCssColor,
  parseCubicBezier,
  parseTimeMs,
  splitCssList,
  tabTooltip,
  toHex,
  transitionFor,
  useNativeGrid,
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
import type { TerminalSurfaceDescriptor } from "./terminalSurfaceProjection";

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
    generation: 7,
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
      generation: 7,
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
      input({ panes: [pane("a", { visible: false, highlight: "file-drop" })] }),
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
    nativeBodies: true,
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

  it("highlights a file drag over the active tab of an agent pane", () => {
    const args = collectArgs({
      surfaces: [surface("t1"), surface("s1", { cellId: "cell-s", kind: "shell" })],
      panes: {
        "cell-1": {
          id: "cell-1",
          kind: "claude-code",
          activeTabId: "t1",
          tabs: [{ id: "t1", sessionId: "raum-t1" }],
        },
        "cell-s": {
          id: "cell-s",
          kind: "shell",
          activeTabId: "s1",
          tabs: [{ id: "s1", sessionId: "raum-s1" }],
        },
      },
    });
    const highlights = (fileDropTarget: string | null) =>
      collectGridPanes({ ...args, fileDropTarget }).map((p) => p.highlight);
    expect(highlights("t1")).toEqual(["file-drop", null]);
    // Shells take dropped paths as plain text: no drop highlight, as on the web.
    expect(highlights("s1")).toEqual([null, null]);
    expect(highlights(null)).toEqual([null, null]);
  });

  it("highlights a review link in the project view, below a file drag", () => {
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
    expect(collectGridPanes({ ...args, fileDropTarget: "t1" })[0].highlight).toBe("file-drop");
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
        p.id,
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

  it("draws shell bodies on the web, and no body natively without the grid's terminals", () => {
    const shell = collectGridPanes(collectArgs({ surfaces: [surface("t1", { kind: "shell" })] }));
    expect(shell[0].tabs[0].nativeBody).toBe(false);
    const off = collectGridPanes(collectArgs({ surfaces: [surface("t1")], nativeBodies: false }));
    expect(off[0].tabs[0].nativeBody).toBe(false);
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

  it("makes the spotlighted tab active in the cross-project view", () => {
    const panes = collectGridPanes(
      collectArgs({
        crossProject: true,
        surfaces: [
          surface("t1", { visible: false, rect: null }),
          surface("t2", { rect: { id: "x", x: 0, y: 0, w: 5000, h: 10000 } }),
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
      }),
    );
    expect(panes[0]).toMatchObject({
      activeTabId: "t2",
      visible: true,
      rect: { x: 0, y: 0, w: 5000, h: 10000 },
    });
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

  it("reads the web frames' transition", () => {
    const style = {
      transitionProperty: "left, right, top, bottom, box-shadow, transform",
      transitionDuration: "0.16s, 0.16s, 0.16s, 0.16s, 0.22s, 0.22s",
      transitionTimingFunction:
        "cubic-bezier(0.2, 0.9, 0.25, 1), cubic-bezier(0.2, 0.9, 0.25, 1), cubic-bezier(0.2, 0.9, 0.25, 1), cubic-bezier(0.2, 0.9, 0.25, 1), ease, cubic-bezier(0.2, 0.9, 0.25, 1)",
    };
    expect(transitionFor("left", style)).toEqual({
      durationMs: 160,
      easing: [0.2, 0.9, 0.25, 1],
    });
    expect(transitionFor("box-shadow", style)).toEqual({
      durationMs: 220,
      easing: [0.25, 0.1, 0.25, 1],
    });
    // Divider drag / window resize switch the transition off.
    expect(
      transitionFor("left", {
        transitionProperty: "all",
        transitionDuration: "0s",
        transitionTimingFunction: "ease",
      }),
    ).toBeNull();
    // Reduced motion.
    expect(
      transitionFor("left", {
        transitionProperty: "left",
        transitionDuration: "0.00001s",
        transitionTimingFunction: "linear",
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

  it("composites translucent tokens over what they sit on", () => {
    const background: [number, number, number, number] = [20, 20, 24, 1];
    // 250 · 0.16 + 20 · 0.84 = 56.8 → 0x39; 250 · 0.16 + 24 · 0.84 = 60.2 → 0x3c.
    expect(toHex(over([250, 250, 250, 0.16], background))).toBe("#39393c");
    expect(toHex(over([255, 255, 255, 0], background))).toBe("#141418");
    expect(toHex(over([255, 0, 0, 1], background))).toBe("#ff0000");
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
      if (command === "native_grid_available") return true;
      if (command === "native_grid_apply") {
        applied.push((args as { snapshot: GridSnapshot }).snapshot);
        return true;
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
});
