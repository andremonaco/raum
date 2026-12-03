import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { onCleanup, onMount } from "solid-js";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn().mockResolvedValue({ harnesses: [] }),
}));

vi.mock("../lib/keymapContext", () => ({
  useKeymap: () => ({
    register: () => () => undefined,
    accelerator: () => undefined,
  }),
}));

/** `setSessionParked` calls (a parked pane's tab goes to the native grid
 *  with `nativeBody: false`), recorded and passed through. */
const grid = vi.hoisted(() => ({
  parkedCalls: [] as Array<[string, boolean]>,
}));

vi.mock("../lib/nativeGrid", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/nativeGrid")>();
  return {
    ...actual,
    setSessionParked: (sessionId: string, parked: boolean) => {
      grid.parkedCalls.push([sessionId, parked]);
      actual.setSessionParked(sessionId, parked);
    },
  };
});

let surfaceMounts = 0;
let surfaceCleanups = 0;
// Counts every call to the whole-session surface projector. Focus changes must
// not move this number — that is the point of task 5.2.
let projectorCalls = 0;

vi.mock("../lib/terminalSurfaceProjection", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../lib/terminalSurfaceProjection")>();
  return {
    ...actual,
    projectTerminalSurfaces: (args: Parameters<typeof actual.projectTerminalSurfaces>[0]) => {
      projectorCalls += 1;
      return actual.projectTerminalSurfaces(args);
    },
  };
});

vi.mock("./terminal-pane", () => ({
  TerminalPane: (props: { surfaceKey?: string; visible?: boolean; active?: boolean }) => {
    onMount(() => {
      surfaceMounts += 1;
    });
    onCleanup(() => {
      surfaceCleanups += 1;
    });
    // Like the real pane: its body, and a web overlay beside it.
    return (
      <div
        data-testid={`terminal-surface-${props.surfaceKey ?? "unknown"}`}
        data-visible={props.visible ? "true" : "false"}
        data-active={props.active ? "true" : "false"}
      >
        <div data-terminal-host data-testid={`body-${props.surfaceKey ?? "unknown"}`} />
        <button type="button" data-testid={`overlay-${props.surfaceKey ?? "unknown"}`} />
      </div>
    );
  },
}));

import { TerminalGrid } from "./terminal-grid";
import { PARK_HIDDEN_AFTER_MS } from "./terminal-grid/surfaces";
import { invoke } from "@tauri-apps/api/core";
import {
  __resetRuntimeLayoutForTests,
  focusedPaneId,
  LAYOUT_UNIT,
  maximizedPaneId,
  setActiveTabId,
  setFocusedPaneId,
  setRuntimeLayout,
  toggleMaximize,
} from "../stores/runtimeLayoutStore";
import {
  __resetProjectStoreForTests,
  setActiveProjectSlug,
  setProjects,
} from "../stores/projectStore";
import { __resetTerminalStoreForTests, setTerminals } from "../stores/terminalStore";
import { setCrossProjectViewMode } from "./top-row";
import { clearExternalDragPreview, setExternalDragPreview } from "../lib/paneDnD";
import { clearReviewPicker, pendingReviewPicker } from "./terminal-grid/review-picker-store";
import { startReview } from "./terminal-grid/review-spawn";
import { __resetProjectionCacheForTests } from "../lib/scopedProjection";
import { activeWorktreeStore, setActiveWorktree } from "../stores/worktreeStore";

function seedProjects(): void {
  setProjects([
    {
      slug: "alpha",
      name: "Alpha",
      color: "#ff0000",
      sigil: "α",
      rootPath: "/tmp/alpha",
      inRepoSettings: false,
      hasRaumToml: false,
      hidden: false,
    },
    {
      slug: "beta",
      name: "Beta",
      color: "#00ff00",
      sigil: "β",
      rootPath: "/tmp/beta",
      inRepoSettings: false,
      hasRaumToml: false,
      hidden: false,
    },
  ]);
  setActiveProjectSlug("alpha");
}

function seedLayout(): void {
  setRuntimeLayout([
    {
      id: "cell-alpha",
      x: 0,
      y: 0,
      w: LAYOUT_UNIT / 2,
      h: LAYOUT_UNIT,
      kind: "codex",
      projectSlug: "alpha",
      activeTabId: "tab-alpha",
      tabs: [{ id: "tab-alpha", sessionId: "session-alpha" }],
    },
    {
      id: "cell-beta",
      x: LAYOUT_UNIT / 2,
      y: 0,
      w: LAYOUT_UNIT / 2,
      h: LAYOUT_UNIT,
      kind: "codex",
      projectSlug: "beta",
      activeTabId: "tab-beta",
      tabs: [{ id: "tab-beta", sessionId: "session-beta" }],
    },
  ]);
}

function seedTerminals(): void {
  setTerminals([
    {
      session_id: "session-alpha",
      project_slug: "alpha",
      worktree_id: null,
      kind: "codex",
      created_unix: 1,
    },
    {
      session_id: "session-beta",
      project_slug: "beta",
      worktree_id: null,
      kind: "codex",
      created_unix: 2,
    },
  ]);
}

describe("TerminalGrid persistent surfaces", () => {
  beforeEach(() => {
    surfaceMounts = 0;
    surfaceCleanups = 0;
    projectorCalls = 0;
    setCrossProjectViewMode(null);
    __resetRuntimeLayoutForTests();
    // `__resetRuntimeLayoutForTests` rewinds `layoutRev` to 0, so a cached
    // projection from the previous test would otherwise be reused for a
    // completely different tree at the same key.
    __resetProjectionCacheForTests();
    __resetProjectStoreForTests();
    __resetTerminalStoreForTests();
    seedProjects();
    seedLayout();
    seedTerminals();
  });

  afterEach(() => {
    clearExternalDragPreview();
    clearReviewPicker();
    cleanup();
  });

  /** The positioned surface frame that owns a mocked pane. */
  function frameOf(key: string): HTMLElement {
    const el = screen.getByTestId(`terminal-surface-${key}`).closest(".terminal-surface-frame");
    if (!el) throw new Error(`no surface frame for ${key}`);
    return el as HTMLElement;
  }

  it("takes hidden hosts out of layout, except a maximize animation's target", () => {
    render(() => <TerminalGrid />);

    const alpha = frameOf("tab-alpha");
    const beta = frameOf("tab-beta");
    expect(alpha.style.display).toBe("");
    expect(beta.style.display).toBe("none");
    // The cached rect survives hiding: show must not wait for geometry.
    expect(beta.style.getPropertyValue("--w-pct")).toBe("100%");

    // Maximize animation target: it moves until the transition ends, so it
    // stays laid out.
    toggleMaximize("cell-beta");
    expect(beta.style.display).toBe("");
  });

  it("toggles maximize on a double-click on the pane's body, not on its overlays", () => {
    render(() => <TerminalGrid />);

    fireEvent.dblClick(screen.getByTestId("overlay-tab-alpha"));
    expect(maximizedPaneId()).toBeNull();

    fireEvent.dblClick(screen.getByTestId("body-tab-alpha"));
    expect(maximizedPaneId()).toBe("cell-alpha");
  });

  it("keeps terminal surfaces mounted across project switches and cross-project filters", () => {
    render(() => <TerminalGrid />);

    expect(surfaceMounts).toBe(2);
    expect(surfaceCleanups).toBe(0);
    expect(screen.getByTestId("terminal-surface-tab-alpha")).toHaveAttribute(
      "data-visible",
      "true",
    );
    expect(screen.getByTestId("terminal-surface-tab-beta")).toHaveAttribute(
      "data-visible",
      "false",
    );

    setActiveProjectSlug("beta");
    expect(surfaceMounts).toBe(2);
    expect(surfaceCleanups).toBe(0);
    expect(screen.getByTestId("terminal-surface-tab-alpha")).toHaveAttribute(
      "data-visible",
      "false",
    );
    expect(screen.getByTestId("terminal-surface-tab-beta")).toHaveAttribute("data-visible", "true");

    setCrossProjectViewMode("completed");
    expect(surfaceMounts).toBe(2);
    expect(surfaceCleanups).toBe(0);
    expect(screen.getByTestId("terminal-surface-tab-alpha")).toHaveAttribute(
      "data-visible",
      "true",
    );
    expect(screen.getByTestId("terminal-surface-tab-beta")).toHaveAttribute("data-visible", "true");
  });

  describe("parking", () => {
    beforeEach(() => {
      vi.useFakeTimers();
      vi.mocked(invoke).mockClear();
      grid.parkedCalls.length = 0;
    });
    afterEach(() => {
      vi.useRealTimers();
    });

    /** The hidden pane (project beta) runs `kind` instead of Codex. */
    function seedBetaAs(kind: "codex" | "shell", withSession = true) {
      setRuntimeLayout([
        {
          id: "cell-alpha",
          x: 0,
          y: 0,
          w: LAYOUT_UNIT / 2,
          h: LAYOUT_UNIT,
          kind: "codex",
          projectSlug: "alpha",
          activeTabId: "tab-alpha",
          tabs: [{ id: "tab-alpha", sessionId: "session-alpha" }],
        },
        {
          id: "cell-beta",
          x: LAYOUT_UNIT / 2,
          y: 0,
          w: LAYOUT_UNIT / 2,
          h: LAYOUT_UNIT,
          kind,
          projectSlug: "beta",
          activeTabId: "tab-beta",
          tabs: [{ id: "tab-beta", sessionId: withSession ? "session-beta" : undefined }],
        },
      ]);
    }

    it.each(["codex", "shell"] as const)(
      "releases a long-hidden %s pane's native terminal, keeping the pane",
      async (kind) => {
        seedBetaAs(kind);
        render(() => <TerminalGrid />);
        expect(surfaceMounts).toBe(2);

        // Hidden, but not for long enough: flipping views keeps the terminal.
        await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS - 1);
        expect(grid.parkedCalls).toEqual([]);

        await vi.advanceTimersByTimeAsync(1);
        // Its tab goes to the grid with `nativeBody: false`…
        expect(grid.parkedCalls).toEqual([["session-beta", true]]);
        // …while the pane itself stays mounted: nothing to reattach later.
        expect(surfaceCleanups).toBe(0);
        expect(screen.getByTestId("terminal-surface-tab-beta")).toBeInTheDocument();
        // The pane the user is looking at is never touched.
        expect(grid.parkedCalls.some(([id]) => id === "session-alpha")).toBe(false);
        // Parking needs no backend call.
        expect(vi.mocked(invoke).mock.calls.map(([command]) => command)).not.toContain(
          "terminal_park",
        );
      },
    );

    it("takes the terminal back when the pane is shown again, without remounting", async () => {
      render(() => <TerminalGrid />);
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS);
      expect(grid.parkedCalls).toEqual([["session-beta", true]]);
      const mounts = surfaceMounts;

      setActiveProjectSlug("beta");
      expect(grid.parkedCalls.at(-1)).toEqual(["session-beta", false]);
      expect(surfaceMounts).toBe(mounts);
      expect(surfaceCleanups).toBe(0);
      expect(screen.getByTestId("terminal-surface-tab-beta")).toHaveAttribute(
        "data-visible",
        "true",
      );
    });

    it("showing a pane before the deadline cancels the park", async () => {
      render(() => <TerminalGrid />);
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS - 1);
      setActiveProjectSlug("beta");
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS * 2);
      // Shown in time: never parked (alpha, hidden now, parks on its own).
      expect(grid.parkedCalls.filter(([id]) => id === "session-beta")).toEqual([]);
    });

    it("parks nothing for a pane without a session yet", async () => {
      seedBetaAs("codex", false);
      render(() => <TerminalGrid />);
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS * 2);
      expect(grid.parkedCalls).toEqual([]);
    });
  });

  it("does not mount dock-only orphan sessions in normal project view", () => {
    setTerminals([
      {
        session_id: "session-alpha",
        project_slug: "alpha",
        worktree_id: null,
        kind: "codex",
        created_unix: 1,
      },
      {
        session_id: "orphan-alpha",
        project_slug: "alpha",
        worktree_id: null,
        kind: "codex",
        created_unix: 3,
      },
    ]);

    render(() => <TerminalGrid />);

    expect(screen.getByTestId("terminal-surface-tab-alpha")).toBeInTheDocument();
    expect(screen.queryByTestId("terminal-surface-orphan:orphan-alpha")).toBeNull();
    expect(surfaceMounts).toBe(2);
  });

  /** Two same-project codex panes side by side, each with a live session. */
  function seedSiblings(): void {
    setRuntimeLayout([
      {
        id: "cell-source",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT / 2,
        h: LAYOUT_UNIT,
        kind: "codex",
        projectSlug: "alpha",
        activeTabId: "tab-source",
        tabs: [
          { id: "tab-source", sessionId: "session-source" },
          { id: "tab-source-2", sessionId: "session-source-2" },
        ],
      },
      {
        id: "cell-sibling",
        x: LAYOUT_UNIT / 2,
        y: 0,
        w: LAYOUT_UNIT / 2,
        h: LAYOUT_UNIT,
        kind: "codex",
        projectSlug: "alpha",
        activeTabId: "tab-sibling",
        tabs: [{ id: "tab-sibling", sessionId: "session-sibling" }],
      },
    ]);
    setTerminals(
      ["session-source", "session-source-2", "session-sibling"].map((session_id, i) => ({
        session_id,
        project_slug: "alpha",
        worktree_id: null,
        kind: "codex" as const,
        created_unix: i + 1,
      })),
    );
  }

  it("projects an externally driven preview onto every pane, the source's slot included", () => {
    seedSiblings();
    render(() => <TerminalGrid />);
    const sourceFrame = frameOf("tab-source");
    const siblingFrame = frameOf("tab-sibling");

    // The native grid's drag settled on the sibling's right edge.
    setExternalDragPreview({
      sourceId: "cell-source",
      targetId: "cell-sibling",
      zone: "right",
      detach: null,
    });
    expect(siblingFrame.style.getPropertyValue("--x-pct")).toBe("0%");
    expect(sourceFrame.style.getPropertyValue("--x-pct")).toBe("50%");
    expect(sourceFrame.style.getPropertyValue("--w-pct")).toBe("50%");
    // The panes' overlay frames follow the preview too.
    const overlay = (cellId: string) =>
      document.querySelector<HTMLElement>(`.pane-overlay-frame[data-cell-id="${cellId}"]`)!;
    expect(overlay("cell-sibling").style.getPropertyValue("--x-pct")).toBe("0%");
    expect(overlay("cell-source").style.getPropertyValue("--x-pct")).toBe("50%");

    clearExternalDragPreview();
    expect(siblingFrame.style.getPropertyValue("--x-pct")).toBe("50%");
    expect(sourceFrame.style.getPropertyValue("--x-pct")).toBe("0%");
  });

  it("previews a tab detach by opening a slot for the new pane", () => {
    seedSiblings();
    render(() => <TerminalGrid />);
    const sourceFrame = frameOf("tab-source");
    const siblingFrame = frameOf("tab-sibling");

    // A tab of `cell-source` dragged onto the sibling's bottom edge.
    setExternalDragPreview({
      sourceId: "cell-detached",
      targetId: "cell-sibling",
      zone: "bottom",
      detach: { fromPaneId: "cell-source", tabId: "tab-source-2" },
    });
    // The sibling yields its lower half; the pane the tab leaves stays put.
    expect(siblingFrame.style.getPropertyValue("--h-pct")).toBe("50%");
    expect(sourceFrame.style.getPropertyValue("--x-pct")).toBe("0%");
    expect(sourceFrame.style.getPropertyValue("--h-pct")).toBe("100%");
  });

  it("draws one overlay frame per layout pane, on its rect, painting nothing", () => {
    seedSiblings();
    render(() => <TerminalGrid />);
    const frames = Array.from(document.querySelectorAll<HTMLElement>(".pane-overlay-frame"));
    expect(frames.map((f) => [f.dataset.cellId, f.dataset.paneId])).toEqual([
      ["cell-source", "tab-source"],
      ["cell-sibling", "tab-sibling"],
    ]);
    expect(frames[1].style.getPropertyValue("--x-pct")).toBe("50%");
    // No web chrome: the native grid draws headers, tabs and dividers.
    expect(document.querySelector(".pane-drag-handle, .pane-divider, .pane-header-tab")).toBeNull();
    expect(frames.every((f) => f.childElementCount === 0)).toBe(true);
  });

  it("shows the review picker in its pane's overlay frame, holding the keyboard", () => {
    seedSiblings();
    render(() => <TerminalGrid />);
    // What the native header's review button sends (`pane-review`).
    expect(startReview("cell-source")).toBe(true);

    expect(pendingReviewPicker()).toEqual({
      cellId: "cell-source",
      reviewedSessionId: "session-source",
      reviewedKind: "codex",
    });
    const picker = screen.getByTestId("review-picker-overlay");
    expect(picker.closest(".pane-overlay-frame")?.getAttribute("data-cell-id")).toBe("cell-source");
    // It takes the keyboard: its first control, the chosen harness, is focused.
    expect(document.activeElement).toHaveAttribute("role", "radio");
    expect(document.activeElement).toHaveAttribute("aria-checked", "true");
    // The picker has the pane to itself while it is open.
    expect(maximizedPaneId()).toBe("cell-source");

    fireEvent.click(screen.getByText("Cancel"));
    expect(pendingReviewPicker()).toBeNull();
    expect(screen.queryByTestId("review-picker-overlay")).toBeNull();
    expect(maximizedPaneId()).toBeNull();
  });

  it("cancels the review picker when its pane leaves the view", () => {
    seedSiblings();
    render(() => <TerminalGrid />);
    expect(startReview("cell-source")).toBe(true);
    expect(screen.getByTestId("review-picker-overlay")).toBeTruthy();

    // Another project in front: the picker's pane is gone from the view, and
    // a picker left pending would keep every terminal off the keyboard.
    setActiveProjectSlug("beta");
    expect(screen.queryByTestId("review-picker-overlay")).toBeNull();
    expect(pendingReviewPicker()).toBeNull();
  });

  it("derives pane-active state from focus without re-running the projector", () => {
    render(() => <TerminalGrid />);

    const alpha = screen.getByTestId("terminal-surface-tab-alpha");
    const beta = screen.getByTestId("terminal-surface-tab-beta");
    expect(alpha).toHaveAttribute("data-active", "false");

    const projectionsAfterMount = projectorCalls;
    const mountsAfterMount = surfaceMounts;

    setFocusedPaneId("cell-alpha");
    expect(alpha).toHaveAttribute("data-active", "true");
    // Hidden surface in another project: never active, even when its cell id
    // happens to be the focused one.
    expect(beta).toHaveAttribute("data-active", "false");

    setFocusedPaneId("cell-beta");
    expect(alpha).toHaveAttribute("data-active", "false");
    expect(beta).toHaveAttribute("data-active", "false");

    // The whole point: focus touched only the two focus consumers. No global
    // re-projection, no remount, no teardown.
    expect(projectorCalls).toBe(projectionsAfterMount);
    expect(surfaceMounts).toBe(mountsAfterMount);
    expect(surfaceCleanups).toBe(0);
  });

  it("flips only the affected hosts' visibility on an A→B project switch", () => {
    render(() => <TerminalGrid />);

    const alpha = screen.getByTestId("terminal-surface-tab-alpha");
    const beta = screen.getByTestId("terminal-surface-tab-beta");
    expect(alpha).toHaveAttribute("data-visible", "true");
    expect(beta).toHaveAttribute("data-visible", "false");

    const mountsBefore = surfaceMounts;
    setActiveProjectSlug("beta");

    expect(alpha).toHaveAttribute("data-visible", "false");
    expect(beta).toHaveAttribute("data-visible", "true");
    expect(surfaceMounts).toBe(mountsBefore);
    expect(surfaceCleanups).toBe(0);
    // Same DOM nodes — the hosts were updated in place, not recreated.
    expect(screen.getByTestId("terminal-surface-tab-alpha")).toBe(alpha);
    expect(screen.getByTestId("terminal-surface-tab-beta")).toBe(beta);
  });

  it("keeps active tab selection off the geometry projection path", () => {
    setRuntimeLayout([
      {
        id: "cell-alpha",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT,
        h: LAYOUT_UNIT,
        kind: "codex",
        projectSlug: "alpha",
        activeTabId: "tab-alpha",
        tabs: [
          { id: "tab-alpha", sessionId: "session-alpha" },
          { id: "tab-alpha-2", sessionId: "session-alpha-2" },
        ],
      },
    ]);

    render(() => <TerminalGrid />);
    const first = screen.getByTestId("terminal-surface-tab-alpha");
    const second = screen.getByTestId("terminal-surface-tab-alpha-2");
    expect(first).toHaveAttribute("data-visible", "true");
    expect(second).toHaveAttribute("data-visible", "false");

    const mountsBefore = surfaceMounts;
    setActiveTabId("cell-alpha", "tab-alpha-2");

    expect(first).toHaveAttribute("data-visible", "false");
    expect(second).toHaveAttribute("data-visible", "true");
    expect(surfaceMounts).toBe(mountsBefore);
    expect(surfaceCleanups).toBe(0);
  });
  it("a notification for a main-worktree pane widens a pinned feature-worktree scope", () => {
    render(() => <TerminalGrid />);
    // cell-alpha has no worktreeId: it lives in the main worktree, which the
    // scope prune keys by the project root path.
    setActiveWorktree("alpha", "/tmp/alpha/.raum/feature");
    window.dispatchEvent(
      new CustomEvent("terminal-focus-requested", { detail: { sessionId: "session-alpha" } }),
    );
    expect(activeWorktreeStore.byProject["alpha"]).toEqual({
      mode: "worktree",
      path: "/tmp/alpha",
    });
    expect(focusedPaneId()).toBe("cell-alpha");
  });
});
