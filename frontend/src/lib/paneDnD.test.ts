import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { leaf, projectToRects, split, type LayoutNode } from "./layoutTree";
import {
  EXTERNAL_PREVIEW_TIMEOUT_MS,
  ROOT_TARGET,
  clearExternalDragPreview,
  externalDragPreview,
  previewLayout,
  setExternalDragPreview,
  type DragPreview,
} from "./paneDnD";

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

// ---- the native grid's drag preview -------------------------------------------

describe("drag preview", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    clearExternalDragPreview();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  const landing = preview({});

  it("is the preview the grid projects until it is cleared", () => {
    expect(externalDragPreview()).toBeNull();
    setExternalDragPreview(landing);
    expect(externalDragPreview()).toEqual(landing);
    clearExternalDragPreview();
    expect(externalDragPreview()).toBeNull();
  });

  it("keeps ROOT_TARGET as the grid-edge sentinel", () => {
    expect(ROOT_TARGET).toBe("__root__");
  });

  it("ends on its own when it is not set again for a while", () => {
    setExternalDragPreview(landing);
    vi.advanceTimersByTime(EXTERNAL_PREVIEW_TIMEOUT_MS - 1);
    expect(externalDragPreview()).toEqual(landing);
    // Setting it again restarts the watchdog.
    setExternalDragPreview(preview({ zone: "top" }));
    vi.advanceTimersByTime(EXTERNAL_PREVIEW_TIMEOUT_MS - 1);
    expect(externalDragPreview()).toMatchObject({ zone: "top" });
    vi.advanceTimersByTime(1);
    expect(externalDragPreview()).toBeNull();
  });

  it("ends on a pointer press in the webview", () => {
    setExternalDragPreview(landing);
    window.dispatchEvent(new PointerEvent("pointerdown"));
    expect(externalDragPreview()).toBeNull();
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
});
