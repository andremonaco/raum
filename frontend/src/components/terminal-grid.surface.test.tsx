import { cleanup, fireEvent, render, screen, within } from "@solidjs/testing-library";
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
    return (
      <div
        data-testid={`terminal-surface-${props.surfaceKey ?? "unknown"}`}
        data-visible={props.visible ? "true" : "false"}
        data-active={props.active ? "true" : "false"}
      />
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
import {
  __setDragStateForTests,
  clearExternalDragPreview,
  setExternalDragPreview,
} from "../lib/paneDnD";
import { clearReviewPicker, pendingReviewPicker } from "./terminal-grid/review-picker-store";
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
    __setDragStateForTests(null);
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
    __setDragStateForTests(null);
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

  function dragFrom(sourceId: string): void {
    __setDragStateForTests({
      sourceId,
      startPointerX: 0,
      startPointerY: 0,
      targetId: null,
      zone: null,
      armed: false,
    });
  }

  it("takes hidden hosts out of layout, except mid-gesture", () => {
    render(() => <TerminalGrid />);

    const alpha = frameOf("tab-alpha");
    const beta = frameOf("tab-beta");
    expect(alpha.style.display).toBe("");
    expect(beta.style.display).toBe("none");
    // The cached rect survives hiding: show must not wait for geometry.
    expect(beta.style.getPropertyValue("--w-pct")).toBe("100%");

    // Drag source: the surface rides the cursor transform, so it has to stay
    // laid out for the whole gesture.
    dragFrom("cell-beta");
    expect(beta.style.display).toBe("");
    __setDragStateForTests(null);
    expect(beta.style.display).toBe("none");

    // Maximize animation target: same reason, until the transition ends.
    toggleMaximize("cell-beta");
    expect(beta.style.display).toBe("");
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
    });
    afterEach(() => {
      vi.mocked(invoke).mockResolvedValue({ harnesses: [] });
      vi.useRealTimers();
    });

    const parkCalls = (): unknown[][] =>
      vi.mocked(invoke).mock.calls.filter(([command]) => command === "terminal_park");

    it("drops a long-hidden agent terminal and remounts it when shown", async () => {
      vi.mocked(invoke).mockImplementation((command: string) =>
        Promise.resolve(command === "terminal_park" ? true : { harnesses: [] }),
      );
      render(() => <TerminalGrid />);
      expect(surfaceMounts).toBe(2);

      // Hidden, but not for long enough: flipping views stays free.
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS - 1);
      expect(parkCalls()).toHaveLength(0);
      expect(surfaceCleanups).toBe(0);

      await vi.advanceTimersByTimeAsync(1);
      expect(parkCalls()).toEqual([["terminal_park", { sessionId: "session-beta" }]]);
      expect(surfaceCleanups).toBe(1);
      expect(screen.queryByTestId("terminal-surface-tab-beta")).toBeNull();
      // The pane the user is looking at is never touched.
      expect(screen.getByTestId("terminal-surface-tab-alpha")).toBeInTheDocument();

      setActiveProjectSlug("beta");
      expect(surfaceMounts).toBe(3);
      expect(screen.getByTestId("terminal-surface-tab-beta")).toHaveAttribute(
        "data-visible",
        "true",
      );
    });

    it("keeps the terminal when the backend has no live bridge to park", async () => {
      vi.mocked(invoke).mockImplementation((command: string) =>
        Promise.resolve(command === "terminal_park" ? false : { harnesses: [] }),
      );
      render(() => <TerminalGrid />);
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS);
      expect(parkCalls()).toHaveLength(1);
      expect(surfaceCleanups).toBe(0);
      // …and it is asked again later rather than staying resident forever.
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS);
      expect(parkCalls()).toHaveLength(2);
    });

    it("showing a pane before the deadline cancels the park", async () => {
      render(() => <TerminalGrid />);
      await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS - 1);
      setActiveProjectSlug("beta");
      await vi.advanceTimersByTimeAsync(10);
      expect(parkCalls().map(([, args]) => args)).not.toContainEqual({ sessionId: "session-beta" });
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

  it("hides the divider layer while a pane is maximized", () => {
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
        tabs: [{ id: "tab-source", sessionId: "session-source" }],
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

    const { container } = render(() => <TerminalGrid />);

    // At rest a row split with two siblings produces one divider.
    expect(container.querySelectorAll(".pane-divider")).toHaveLength(1);

    toggleMaximize("cell-source");
    expect(container.querySelectorAll(".pane-divider")).toHaveLength(0);

    // Restoring brings the divider back.
    toggleMaximize("cell-source");
    expect(container.querySelectorAll(".pane-divider")).toHaveLength(1);
  });

  it("ghosts the dragged surface and reflows siblings to preview rects", () => {
    // Two siblings in the same project so both stay in the active tree under
    // a same-project drag (the default seed splits siblings across projects,
    // which would prune cell-beta out of the active scope).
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
        tabs: [{ id: "tab-source", sessionId: "session-source" }],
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
    setTerminals([
      {
        session_id: "session-source",
        project_slug: "alpha",
        worktree_id: null,
        kind: "codex",
        created_unix: 1,
      },
      {
        session_id: "session-sibling",
        project_slug: "alpha",
        worktree_id: null,
        kind: "codex",
        created_unix: 2,
      },
    ]);

    render(() => <TerminalGrid />);

    const sourceFrame = screen
      .getByTestId("terminal-surface-tab-source")
      .closest(".terminal-surface-frame") as HTMLElement;
    const siblingFrame = screen
      .getByTestId("terminal-surface-tab-sibling")
      .closest(".terminal-surface-frame") as HTMLElement;
    expect(sourceFrame).toBeTruthy();
    expect(siblingFrame).toBeTruthy();

    // Pre-drag: sibling at the right half (committed rect).
    expect(siblingFrame.style.getPropertyValue("--x-pct")).toBe("50%");
    expect(sourceFrame.dataset.dragging).toBe("false");

    // Drive a drag from `cell-source` toward the sibling's `right` edge.
    // Pure preview-tree replay: source removed → sibling collapses to full
    // width → source re-inserted to the right of sibling. Net effect:
    // sibling x goes 50% → 0%, occupying the left half. `armed: true` because
    // the edge-split preview reflow only engages after the dwell elapses (the
    // dwell gate itself is covered in paneDnD.test.ts).
    __setDragStateForTests({
      sourceId: "cell-source",
      startPointerX: 0,
      startPointerY: 0,
      targetId: "cell-sibling",
      zone: "right",
      armed: true,
    });

    // Source surface marks itself as the ghost (CSS ride-along key).
    expect(sourceFrame.dataset.dragging).toBe("true");
    expect(sourceFrame.classList.contains("surface-dragging-source")).toBe(true);
    expect(siblingFrame.classList.contains("surface-dragging-source")).toBe(false);

    // Sibling has reflowed to its preview rect, in lockstep with the chrome.
    expect(siblingFrame.style.getPropertyValue("--x-pct")).toBe("0%");

    // Once latched, the dragged source ALSO settles into its slot (the dragged
    // pane is its own landing preview) — it takes the right half, marked
    // `is-edge-snapped` so its chrome drops the cursor transform.
    expect(sourceFrame.classList.contains("is-edge-snapped")).toBe(true);
    expect(sourceFrame.style.getPropertyValue("--x-pct")).toBe("50%");
    expect(sourceFrame.style.getPropertyValue("--w-pct")).toBe("50%");

    __setDragStateForTests(null);
    expect(sourceFrame.dataset.dragging).toBe("false");
    expect(sourceFrame.classList.contains("surface-dragging-source")).toBe(false);
    expect(siblingFrame.style.getPropertyValue("--x-pct")).toBe("50%");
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
    // Not a web drag: nothing is lifted or ghosted on the web side.
    expect(sourceFrame.dataset.dragging).toBe("false");
    expect(sourceFrame.classList.contains("surface-dragging-source")).toBe(false);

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

  it("starts a review from the pane header's review button", () => {
    seedSiblings();
    render(() => <TerminalGrid />);
    const header = screen.getByTestId("pane-header-cell-source");
    fireEvent.click(within(header).getByTitle("Review this session"));

    expect(pendingReviewPicker()).toEqual({
      cellId: "cell-source",
      reviewedSessionId: "session-source",
      reviewedKind: "codex",
    });
    expect(screen.getByTestId("review-picker-overlay")).toBeInTheDocument();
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

  it("offers the review button only on agent panes whose active tab has a session", () => {
    setRuntimeLayout([
      {
        id: "cell-shell",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT / 2,
        h: LAYOUT_UNIT,
        kind: "shell",
        activeTabId: "tab-shell",
        tabs: [{ id: "tab-shell", sessionId: "session-shell" }],
      },
      {
        id: "cell-fresh",
        x: LAYOUT_UNIT / 2,
        y: 0,
        w: LAYOUT_UNIT / 2,
        h: LAYOUT_UNIT,
        kind: "codex",
        projectSlug: "alpha",
        activeTabId: "tab-fresh",
        tabs: [{ id: "tab-fresh" }],
      },
    ]);
    render(() => <TerminalGrid />);
    for (const cell of ["cell-shell", "cell-fresh"]) {
      const header = screen.getByTestId(`pane-header-${cell}`);
      expect(within(header).queryByTitle("Review this session")).toBeNull();
    }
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
