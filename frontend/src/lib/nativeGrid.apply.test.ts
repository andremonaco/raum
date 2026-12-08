/**
 * A snapshot the native grid does not take (`native_grid_apply` rejects):
 * the user must hear about it. Its own file, because the library status it
 * can change is the page's, once.
 */
import { createRoot, createSignal } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  apply: (): Promise<unknown> => Promise.resolve(null),
  applies: 0,
}));

vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn(async (command: string) => {
    if (command === "native_grid_status") return { loaded: true, reason: null };
    if (command === "native_grid_apply") {
      h.applies += 1;
      return h.apply();
    }
    return undefined;
  }),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => undefined),
}));
vi.mock("solid-sonner", () => ({ toast: { error: vi.fn() } }));

import { toast } from "solid-sonner";
import { leaf } from "./layoutTree";
import { nativeLibraryStatus, useNativeGrid } from "./nativeGrid";
import type { TerminalSurfaceDescriptor } from "./terminalSurfaceProjection";
import { LAYOUT_UNIT } from "../stores/runtimeLayoutStore";

/** A running grid over one pane whose width the test can change, so every
 *  change sends a new snapshot. */
async function startGrid() {
  const [width, setWidth] = createSignal(LAYOUT_UNIT);
  const root = document.createElement("div");
  document.body.append(root);
  const surface = (): TerminalSurfaceDescriptor => ({
    key: "a1",
    source: "layout",
    kind: "claude-code",
    sessionId: "raum-a1",
    cellId: "a",
    tabId: "a1",
    rect: { id: "a", x: 0, y: 0, w: width(), h: LAYOUT_UNIT },
    visible: true,
    maximized: false,
  });
  const dispose = createRoot((dispose) => {
    useNativeGrid({
      root: () => root,
      surfaces: () => [surface()],
      tree: () => leaf("a"),
      preview: () => null,
      maximized: () => null,
      crossProjectMode: () => null,
      viewKey: () => "p|*",
    });
    return dispose;
  });
  await vi.waitFor(() => expect(h.applies).toBeGreaterThan(0));
  return {
    /** Send another snapshot and wait until it was applied or refused. */
    async change(): Promise<void> {
      const before = h.applies;
      setWidth((w) => w - 100);
      await vi.waitFor(() => expect(h.applies).toBeGreaterThan(before));
      await new Promise((resolve) => setTimeout(resolve, 0));
    },
    dispose: () => {
      dispose();
      root.remove();
    },
  };
}

describe("a snapshot the native grid refuses", () => {
  afterEach(() => {
    vi.mocked(toast.error).mockClear();
  });

  it("is told once when it keeps failing, and tried again with the next snapshot", async () => {
    const grid = await startGrid();
    try {
      h.apply = () => Promise.reject("bad window handle");
      await grid.change();
      await grid.change();
      expect(toast.error).not.toHaveBeenCalled();
      await grid.change();
      expect(toast.error).toHaveBeenCalledTimes(1);
      await grid.change();
      expect(toast.error).toHaveBeenCalledTimes(1);

      // It works again: a new run of failures is told again.
      h.apply = () => Promise.resolve(null);
      await grid.change();
      h.apply = () => Promise.reject("bad window handle");
      await grid.change();
      await grid.change();
      await grid.change();
      expect(toast.error).toHaveBeenCalledTimes(2);
      expect(nativeLibraryStatus()).toEqual({ state: "loaded" });
    } finally {
      grid.dispose();
    }
  });

  it("is sent again by itself when nothing in the layout changes", async () => {
    h.apply = () => Promise.reject("bad window handle");
    const grid = await startGrid();
    try {
      // The first snapshot was refused and the layout stays as it is: the
      // retry has to come from the grid itself.
      const refused = h.applies;
      h.apply = () => Promise.resolve(null);
      await vi.waitFor(() => expect(h.applies).toBeGreaterThan(refused), { timeout: 2_000 });
    } finally {
      grid.dispose();
    }
  });

  // Last: it turns the page's library status to missing.
  it("shows the error screen's case when the library is gone", async () => {
    const grid = await startGrid();
    try {
      h.apply = () =>
        Promise.reject("unavailable: The native terminal library could not be loaded.");
      await grid.change();
      expect(nativeLibraryStatus()).toEqual({
        state: "missing",
        reason: "The native terminal library could not be loaded.",
      });
      expect(toast.error).not.toHaveBeenCalled();
    } finally {
      grid.dispose();
    }
  });
});
