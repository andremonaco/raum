import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { leaf, projectToRects, split, type LayoutNode } from "./layoutTree";
import {
  EDGE_PREVIEW_DWELL_MS,
  EXTERNAL_PREVIEW_TIMEOUT_MS,
  ROOT_TARGET,
  __setDragStateForTests,
  beginDrag,
  cancelDrag,
  clearExternalDragPreview,
  dragPreview,
  dragState,
  externalDragPreview,
  paneZone,
  previewLayout,
  setExternalDragPreview,
  type DragPreview,
  type DropResult,
} from "./paneDnD";

// ---- paneZone (pure) ------------------------------------------------------

describe("paneZone — fractional + px-capped edge bands", () => {
  it("is no landing in the pane's interior", () => {
    expect(paneZone(100, 100, new DOMRect(0, 0, 200, 200))).toBeNull();
  });

  it("classifies an edge hit when the cursor is inside the band", () => {
    // 200 px pane: 15 % = 30 px enter band; cursor at x=10 is well inside left.
    expect(paneZone(10, 100, new DOMRect(0, 0, 200, 200))).toBe("left");
  });

  it("on a small pane the fraction binds, not the px cap", () => {
    // 100 px pane: 15 % = 15 px; px cap is 32 → fraction wins.
    expect(paneZone(16, 50, new DOMRect(0, 0, 100, 100))).toBeNull();
    expect(paneZone(12, 50, new DOMRect(0, 0, 100, 100))).toBe("left");
  });

  it("on a large pane the px cap binds, not the fraction", () => {
    // 1000 px pane: 15 % = 150 px; px cap is 32 → cap wins.
    expect(paneZone(50, 500, new DOMRect(0, 0, 1000, 1000))).toBeNull();
    expect(paneZone(30, 500, new DOMRect(0, 0, 1000, 1000))).toBe("left");
  });

  it("hysteresis: prev edge holds until cursor crosses the (capped) exit band", () => {
    const r = new DOMRect(0, 0, 1000, 1000);
    // Enter band = 32 px; exit band = 64 px (also px-capped).
    expect(paneZone(50, 500, r, "left")).toBe("left");
    expect(paneZone(70, 500, r, "left")).toBeNull();
  });

  it("picks the closest edge when the cursor is inside multiple bands (corner)", () => {
    expect(paneZone(5, 8, new DOMRect(0, 0, 200, 200))).toBe("left");
    expect(paneZone(8, 5, new DOMRect(0, 0, 200, 200))).toBe("top");
  });
});

// ---- the web pointer drag ---------------------------------------------------

describe("beginDrag", () => {
  let rootEl: HTMLElement;
  let rafCallbacks: Array<FrameRequestCallback>;
  let originalRequestAnimationFrame: typeof globalThis.requestAnimationFrame;
  let originalCancelAnimationFrame: typeof globalThis.cancelAnimationFrame;

  beforeEach(() => {
    rootEl = document.createElement("div");
    rootEl.setAttribute("data-dnd-root", "true");
    // Force a stable root rect so cellToRect math is deterministic.
    Object.defineProperty(rootEl, "getBoundingClientRect", {
      value: () => new DOMRect(0, 0, 1000, 1000),
    });
    document.body.appendChild(rootEl);

    // Synchronous rAF: queue callbacks and let tests flush them on demand.
    rafCallbacks = [];
    originalRequestAnimationFrame = globalThis.requestAnimationFrame;
    originalCancelAnimationFrame = globalThis.cancelAnimationFrame;
    globalThis.requestAnimationFrame = ((cb: FrameRequestCallback) => {
      rafCallbacks.push(cb);
      return rafCallbacks.length;
    }) as typeof globalThis.requestAnimationFrame;
    globalThis.cancelAnimationFrame = ((id: number) => {
      if (id > 0 && id <= rafCallbacks.length) {
        rafCallbacks[id - 1] = () => undefined;
      }
    }) as typeof globalThis.cancelAnimationFrame;
    // Fake only the timers the dwell uses; rAF stays on the queue above.
    vi.useFakeTimers({
      toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"],
    });
  });

  afterEach(() => {
    cancelDrag();
    rootEl.remove();
    __setDragStateForTests(null);
    vi.useRealTimers();
    globalThis.requestAnimationFrame = originalRequestAnimationFrame;
    globalThis.cancelAnimationFrame = originalCancelAnimationFrame;
  });

  function flushRaf(): void {
    const pending = rafCallbacks;
    rafCallbacks = [];
    for (const cb of pending) cb(performance.now());
  }

  /** Three side-by-side panes filling the 1000×1000 root. */
  const THREE_CELLS = [
    { id: "src", x: 0, y: 0, w: 3333, h: 10000 },
    { id: "mid", x: 3333, y: 0, w: 3334, h: 10000 },
    { id: "rgt", x: 6667, y: 0, w: 3333, h: 10000 },
  ];

  function start(onDrop: (r: DropResult) => void = () => undefined): void {
    const event = new PointerEvent("pointerdown", { clientX: 100, clientY: 500 });
    beginDrag({
      sourceId: "src",
      event,
      rootEl,
      cells: THREE_CELLS,
      layoutUnit: 10000,
      onDrop,
    });
  }

  function move(x: number, y: number): void {
    document.dispatchEvent(new PointerEvent("pointermove", { clientX: x, clientY: y }));
    flushRaf();
  }

  it("classifies the edge band of the pane under the pointer", () => {
    start();
    move(345, 500); // mid's left edge (boundary ~px 333)
    expect(dragState()).toMatchObject({ targetId: "mid", zone: "left", armed: false });
  });

  it("has no landing in a pane's interior", () => {
    start();
    move(500, 500);
    expect(dragState()).toMatchObject({ targetId: null, zone: null, armed: false });
    expect(dragPreview()).toBeNull();
  });

  it("arms an edge zone after the dwell, and only then previews it", () => {
    start();
    move(345, 500);
    vi.advanceTimersByTime(EDGE_PREVIEW_DWELL_MS - 20);
    expect(dragState()?.armed).toBe(false);
    expect(dragPreview()).toBeNull();
    vi.advanceTimersByTime(40);
    expect(dragState()?.armed).toBe(true);
    expect(dragPreview()).toEqual({ sourceId: "src", targetId: "mid", zone: "left", detach: null });
  });

  it("keeps the dwell while the pointer stays on the zone", () => {
    start();
    move(345, 500);
    vi.advanceTimersByTime(EDGE_PREVIEW_DWELL_MS + 1);
    move(346, 510);
    expect(dragState()?.armed).toBe(true);
  });

  it("sweeping between zones restarts the dwell", () => {
    start();
    move(345, 500); // mid LEFT
    vi.advanceTimersByTime(EDGE_PREVIEW_DWELL_MS - 20);
    move(655, 500); // mid RIGHT — fresh dwell
    expect(dragState()?.zone).toBe("right");
    vi.advanceTimersByTime(EDGE_PREVIEW_DWELL_MS - 20);
    expect(dragState()?.armed).toBe(false);
    vi.advanceTimersByTime(40);
    expect(dragState()?.armed).toBe(true);
  });

  it("leaving every zone cancels the dwell", () => {
    start();
    move(345, 500);
    move(500, 500); // mid's interior
    vi.advanceTimersByTime(EDGE_PREVIEW_DWELL_MS * 3);
    expect(dragState()).toMatchObject({ targetId: null, zone: null, armed: false });
  });

  it("classifies the grid's outer edge as a root zone", () => {
    start();
    move(995, 500);
    expect(dragState()).toMatchObject({ targetId: ROOT_TARGET, zone: "right" });
    vi.advanceTimersByTime(EDGE_PREVIEW_DWELL_MS + 1);
    expect(dragPreview()).toMatchObject({ targetId: ROOT_TARGET, zone: "right" });
  });

  it("drops on the zone under the pointer at release", () => {
    const drops: DropResult[] = [];
    start((r) => drops.push(r));
    move(345, 500);
    document.dispatchEvent(new PointerEvent("pointerup", { clientX: 345, clientY: 500 }));
    expect(drops).toEqual([{ sourceId: "src", targetId: "mid", zone: "left" }]);
    expect(dragState()).toBeNull();
  });

  it("releasing over a pane's interior drops nowhere", () => {
    const drops: DropResult[] = [];
    start((r) => drops.push(r));
    move(345, 500);
    document.dispatchEvent(new PointerEvent("pointerup", { clientX: 500, clientY: 500 }));
    expect(drops).toEqual([{ sourceId: "src", targetId: null, zone: null }]);
  });

  it("Escape cancels the drag", () => {
    const drops: DropResult[] = [];
    start((r) => drops.push(r));
    move(345, 500);
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(dragState()).toBeNull();
    expect(drops).toEqual([{ sourceId: "src", targetId: null, zone: null }]);
  });

  it("ROOT_TARGET sentinel is unchanged", () => {
    expect(ROOT_TARGET).toBe("__root__");
  });
});

// ---- previewLayout (pure) -----------------------------------------------------

function rects(tree: LayoutNode | null): Record<string, [number, number, number, number]> {
  const out: Record<string, [number, number, number, number]> = {};
  for (const r of projectToRects(tree, 10000)) out[r.id] = [r.x, r.y, r.w, r.h];
  return out;
}

const preview = (extra: Partial<DragPreview>): DragPreview => ({
  sourceId: "a",
  targetId: "b",
  zone: "bottom",
  detach: null,
  ...extra,
});

describe("previewLayout", () => {
  const two = split("row", [leaf("a"), leaf("b")]);

  it("moves a pane to an edge of another pane", () => {
    expect(rects(previewLayout(two, preview({})))).toEqual({
      b: [0, 0, 10000, 5000],
      a: [0, 5000, 10000, 5000],
    });
  });

  it("moves a pane to an edge of the grid", () => {
    const three = split("row", [leaf("a"), leaf("b"), leaf("c")]);
    const out = previewLayout(
      three,
      preview({ sourceId: "c", targetId: ROOT_TARGET, zone: "top" }),
    );
    expect(rects(out).c).toEqual([0, 0, 10000, 5000]);
    expect(rects(out).a).toEqual([0, 5000, 5000, 5000]);
  });

  it("previews a tab detach as a new pane, keeping the pane it leaves", () => {
    const out = previewLayout(
      two,
      preview({
        sourceId: "new",
        targetId: "a",
        zone: "right",
        detach: { fromPaneId: "a", tabId: "t" },
      }),
    );
    expect(rects(out)).toEqual({
      a: [0, 0, 2500, 10000],
      new: [2500, 0, 2500, 10000],
      b: [5000, 0, 5000, 10000],
    });
  });

  it("has no preview when it cannot apply", () => {
    // Onto itself.
    expect(previewLayout(two, preview({ targetId: "a" }))).toBeNull();
    // Target or source not in the tree (another project's pane).
    expect(previewLayout(two, preview({ targetId: "zz" }))).toBeNull();
    expect(previewLayout(two, preview({ sourceId: "zz" }))).toBeNull();
    // Nothing left to split once the only pane is lifted.
    expect(previewLayout(leaf("a"), preview({ targetId: ROOT_TARGET }))).toBeNull();
    // A detach from a pane that is not shown, or onto an id already taken.
    const detach = { fromPaneId: "zz", tabId: "t" };
    expect(previewLayout(two, preview({ sourceId: "new", detach }))).toBeNull();
    expect(
      previewLayout(
        two,
        preview({ sourceId: "b", targetId: "a", detach: { fromPaneId: "a", tabId: "t" } }),
      ),
    ).toBeNull();
  });
});

// ---- externally driven preview -----------------------------------------------

describe("external drag preview", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    clearExternalDragPreview();
    __setDragStateForTests(null);
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  const landing = preview({});

  it("is the preview the grid projects, and leaves the web drag state alone", () => {
    setExternalDragPreview(landing);
    expect(externalDragPreview()).toEqual(landing);
    expect(dragPreview()).toEqual(landing);
    expect(dragState()).toBeNull();
    clearExternalDragPreview();
    expect(dragPreview()).toBeNull();
  });

  it("ends on its own when it is not set again for a while", () => {
    setExternalDragPreview(landing);
    vi.advanceTimersByTime(EXTERNAL_PREVIEW_TIMEOUT_MS - 1);
    expect(dragPreview()).toEqual(landing);
    // Setting it again restarts the watchdog.
    setExternalDragPreview(preview({ zone: "top" }));
    vi.advanceTimersByTime(EXTERNAL_PREVIEW_TIMEOUT_MS - 1);
    expect(dragPreview()).toMatchObject({ zone: "top" });
    vi.advanceTimersByTime(1);
    expect(dragPreview()).toBeNull();
  });

  it("ends on a pointer press in the webview", () => {
    setExternalDragPreview(landing);
    window.dispatchEvent(new PointerEvent("pointerdown"));
    expect(dragPreview()).toBeNull();
  });

  it("leaves no listener or timer behind once cleared", () => {
    const add = vi.spyOn(window, "addEventListener");
    const remove = vi.spyOn(window, "removeEventListener");
    setExternalDragPreview(landing);
    setExternalDragPreview(preview({ zone: "top" }));
    clearExternalDragPreview();
    const added = add.mock.calls.filter(([type]) => type === "pointerdown");
    const removed = remove.mock.calls.filter(([type]) => type === "pointerdown");
    expect(added).toHaveLength(1);
    expect(removed).toHaveLength(1);
    expect(removed[0][1]).toBe(added[0][1]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("takes precedence over a web drag's armed zone", () => {
    __setDragStateForTests({
      sourceId: "x",
      startPointerX: 0,
      startPointerY: 0,
      targetId: "y",
      zone: "left",
      armed: true,
    });
    expect(dragPreview()).toMatchObject({ sourceId: "x", targetId: "y" });
    setExternalDragPreview(landing);
    expect(dragPreview()).toEqual(landing);
  });
});
