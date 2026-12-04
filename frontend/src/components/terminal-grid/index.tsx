/**
 * <TerminalGrid> — the BSP split-tree terminal grid.
 *
 * The web layout store owns the layout; the native grid (`lib/nativeGrid.ts`,
 * `native/PLAN.md`) draws it: every pane's frame, header, tabs and dividers,
 * and a terminal for every tab with a session. It hands the user's gestures
 * (focus, tabs, splits, drags, dividers, maximize) back through the same store
 * calls. What stays web here:
 *
 *   - **Surface layer** — one `<TerminalSurfaceHost>` per tab
 *     (`surfaces.tsx`), each a `<TerminalPane>` that runs the session
 *     lifecycle and holds the pane's web overlays over the native body. Hosts
 *     are positioned absolutely via percentage coords derived from the tree
 *     projection (`x/y/w/h` on a 10 000-unit grid) and stay at the same DOM
 *     position across any layout mutation, so a pane's lifecycle survives
 *     every reflow.
 *   - **Pane overlay layer** — one `<PaneOverlayFrame>` per layout pane for
 *     its review picker, and the review chips between linked panes.
 *   - The empty states, the dock and the tab menu.
 *
 * A native drag that settles on a zone previews its landing here
 * (`externalDragPreview`): the projected tree moves the web surfaces and the
 * native panes together. Spawn events split the focused pane along its longer
 * axis; closing a pane collapses the tree and its sibling absorbs the space.
 */

import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  createResource,
  createSignal,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { resolveSpawnWorktree } from "../../lib/resolveSpawnWorktree";
import {
  getCrossProjectProjection,
  setCrossProjectProjectionCacheMaxSize,
} from "../../lib/crossProjectProjection";
import { useKeymap } from "../../lib/keymapContext";
import { projectToRects, type LayoutNode, type Rect } from "../../lib/layoutTree";
import { externalDragPreview, previewLayout } from "../../lib/paneDnD";
import { WINDOW_RESIZE_ACTIVE_CLASS, installWindowResizeClass } from "../../lib/gridResizeClass";
import { installKeyboardHandoff } from "../../lib/keyboardHandoff";
import { useNativeGrid } from "../../lib/nativeGrid";
import { createPaneEnterTracker } from "../../lib/paneMotion";
import { TERMINAL_SELF_HEAL_EVENT, type TerminalSelfHealDetail } from "../../lib/paneEvents";
import { timeMemoSettle } from "../../lib/perf";
import {
  projectionPrewarmSteps,
  setProjectionCacheMaxSize,
  type ScopedProjection,
} from "../../lib/scopedProjection";
import { activateView, currentNavigationGeneration } from "../../lib/viewActivation";
import {
  projectTerminalSurfaces,
  type TerminalSurfaceDescriptor,
} from "../../lib/terminalSurfaceProjection";
import { activeProjectSlug, projectBySlug, projectStore } from "../../stores/projectStore";
import {
  LAYOUT_UNIT,
  addCellTab,
  activeLayoutHydrationSettled,
  clearMaximize,
  cycleFocus,
  focusPaneByIndex,
  focusByDirection,
  focusedPaneId,
  layoutRev,
  maximizeAnim,
  maximizedPaneId,
  minimizePane,
  minimizedPaneIds,
  movePaneDirectional,
  nextCellId,
  nextTabId,
  nudgeFocusedDivider,
  removeCell,
  restorePane,
  runtimeLayoutStore,
  setActiveTabId,
  setFocusedPaneId,
  splitFocusedOrRoot,
  toggleMaximize,
  undoLayout,
  type CellKind,
  type PaneContent,
  type PromptAuthor,
} from "../../stores/runtimeLayoutStore";
import { toast } from "solid-sonner";
import { listCrossProjectHarnessSessions, terminalStore } from "../../stores/terminalStore";
import {
  ALL_WORKTREES_SCOPE,
  activeWorktreeStore,
  matchesWorktreeScope,
} from "../../stores/worktreeStore";
import { Dock } from "../dock";
import { FolderIcon, HARNESS_ICONS } from "../icons";
import { crossProjectViewMode, setCrossProjectViewMode } from "../top-row";
import { PlusGlyph } from "./glyphs";
import { PaneOverlayFrame } from "./pane-overlay-frame";
import { ReviewBracesLayer } from "./review-overlay";
import { TabMenuHost } from "./tab-menu";
import { TerminalSurfaceLayer } from "./surfaces";
import { KIND_LABELS } from "./constants";
import { getScopedProjection, requestTerminalKill } from "./utils";
import { runDefault as runSuggestedDefault } from "../../lib/suggestedCommands";

export const TerminalGrid: Component = () => {
  const keymap = useKeymap();
  const [rootEl, setRootEl] = createSignal<HTMLDivElement | null>(null);

  // Main-worktree path for the active project. Used by the scope prune as
  // the fallback bucket for panes that carry no `worktreeId` (pre-change
  // terminals — see `pruneTreeByScope`).
  const activeMainPath = createMemo<string | undefined>(
    () => projectBySlug().get(activeProjectSlug() ?? "")?.rootPath,
  );
  const activeScope = createMemo(
    () => activeWorktreeStore.byProject[activeProjectSlug() ?? ""] ?? ALL_WORKTREES_SCOPE,
  );

  // PREWARM (deferred + gesture-gated).
  //
  // Prewarming re-projects EVERY known project's tree, and `layoutRev` bumps
  // once per rAF frame while a divider is being dragged — so running it inline
  // meant paying the full cross-project projection cost dozens of times a
  // second for geometry the user is still changing. Instead the effect only
  // arms a short trailing timer; a burst of revs coalesces to a single
  // prewarm, and while a pane drag or a divider/window resize is in flight the
  // timer simply re-arms until the gesture settles. The pass itself is then
  // sliced one (project, scope) at a time — see `runPrewarmSlice`.
  const PREWARM_IDLE_MS = 150;
  /** Deadline fallback for `requestIdleCallback` so a permanently busy app
   *  still warms one scope at a time instead of never warming at all. */
  const PREWARM_DEADLINE_MS = 500;
  let prewarmTimer: ReturnType<typeof setTimeout> | null = null;
  const gridGestureActive = (): boolean => {
    if (externalDragPreview() !== null) return true;
    const root = rootEl();
    if (!root) return false;
    return (
      root.classList.contains("is-resizing") || root.classList.contains(WINDOW_RESIZE_ACTIVE_CLASS)
    );
  };
  // One (project, scope) per idle slice — never the whole all-project pass in
  // a single timeout. Each slice re-checks the captured layout revision and
  // navigation generation, so a switch mid-pass abandons the remaining work
  // instead of holding the main thread while the user waits for their view.
  let prewarmSteps: Array<() => void> = [];
  let prewarmRev = -1;
  let prewarmNav = -1;
  let cancelPrewarmSlice: (() => void) | null = null;

  function scheduleIdleSlice(cb: () => void): () => void {
    const idle = (globalThis as { requestIdleCallback?: typeof requestIdleCallback })
      .requestIdleCallback;
    if (typeof idle === "function") {
      // `timeout` is the deadline fallback: an app that never goes idle still
      // makes prewarm progress instead of starving forever.
      const id = idle(() => cb(), { timeout: PREWARM_DEADLINE_MS });
      return () => cancelIdleCallback(id);
    }
    const id = setTimeout(cb, 0);
    return () => clearTimeout(id);
  }

  function abandonPrewarm(): void {
    prewarmSteps = [];
    cancelPrewarmSlice?.();
    cancelPrewarmSlice = null;
  }

  function runPrewarmSlice(): void {
    cancelPrewarmSlice = null;
    // Superseded: a real layout mutation invalidated the cache keys we were
    // warming, or the user navigated. Drop the rest and let the trailing timer
    // start a fresh pass once things settle.
    if (prewarmRev !== layoutRev() || prewarmNav !== currentNavigationGeneration()) {
      abandonPrewarm();
      schedulePrewarm();
      return;
    }
    if (gridGestureActive()) {
      abandonPrewarm();
      schedulePrewarm();
      return;
    }
    const step = prewarmSteps.shift();
    if (!step) return;
    step();
    if (prewarmSteps.length > 0) cancelPrewarmSlice = scheduleIdleSlice(runPrewarmSlice);
  }

  const runPrewarm = (): void => {
    prewarmTimer = null;
    // Still mid-gesture — check back rather than projecting geometry that is
    // about to change again on the next frame.
    if (gridGestureActive()) {
      schedulePrewarm();
      return;
    }
    const projects = projectStore.items;
    if (projects.length === 0) return;
    setProjectionCacheMaxSize(Math.max(16, projects.length * 2));
    abandonPrewarm();
    prewarmRev = layoutRev();
    prewarmNav = currentNavigationGeneration();
    prewarmSteps = projectionPrewarmSteps({
      layoutRev: prewarmRev,
      tree: runtimeLayoutStore.tree,
      panes: runtimeLayoutStore.panes,
      projects,
      scopesByProject: activeWorktreeStore.byProject,
    });
    if (prewarmSteps.length > 0) cancelPrewarmSlice = scheduleIdleSlice(runPrewarmSlice);
  };
  function schedulePrewarm(): void {
    if (prewarmTimer !== null) clearTimeout(prewarmTimer);
    prewarmTimer = setTimeout(runPrewarm, PREWARM_IDLE_MS);
  }
  createEffect(() => {
    // Subscriptions only — the actual read happens at fire time so the
    // prewarm always warms the *latest* revision, not the one that armed it.
    // Touch exactly what the prewarm consumes (layout revision, project
    // identity/paths, each project's active scope) so nothing stops re-arming.
    void layoutRev();
    for (const project of projectStore.items) {
      void project.slug;
      void project.rootPath;
      void activeWorktreeStore.byProject[project.slug];
    }
    schedulePrewarm();
  });
  onCleanup(() => {
    if (prewarmTimer !== null) {
      clearTimeout(prewarmTimer);
      prewarmTimer = null;
    }
    abandonPrewarm();
  });

  // Pruned tree + rect projection for the active project tab. Both drop
  // every leaf whose pane belongs to a different project or worktree.
  // Results are keyed on the layout revision + scope, so repeat tab
  // switches to the same project are a single map lookup.
  const projection = createMemo<ScopedProjection>(() =>
    getScopedProjection(layoutRev(), activeProjectSlug(), activeScope(), activeMainPath()),
  );
  const activeTree = createMemo<LayoutNode | null>(() => projection().tree);
  const activeRectMap = createMemo<ReadonlyMap<string, Rect>>(() => projection().rects);

  // LIVE-PREVIEW TREE.
  //
  // While the native grid's drag rests on a drop zone, replay the would-be
  // mutation *locally* using the same pure tree ops the commit path uses
  // (`previewLayout`). Panes then render at their projected positions, so the
  // grid reflows under the cursor and the user sees the final layout before
  // releasing. Nothing touches the real store until the drop — if the drag
  // leaves the zone, the preview clears and the real layout is untouched.
  // Defined here (above `terminalSurfaces`) so the surface projection memo
  // can route preview rects without a forward TDZ.
  const previewTree = createMemo<LayoutNode | null>(() => {
    const preview = externalDragPreview();
    const base = activeTree();
    if (!preview || !base) return null;
    return previewLayout(base, preview);
  });

  // Projected cell geometry keyed by pane id. Both the pane overlay frames and
  // `terminalSurfaces` consume this so they reflow in lockstep during a drag.
  const previewCellMap = createMemo<Map<string, Rect> | null>(() => {
    const pt = previewTree();
    if (!pt) return null;
    const rects = projectToRects(pt, LAYOUT_UNIT);
    return new Map(rects.map((r) => [r.id, r]));
  });

  // Cells that belong to the active tree, preserving store identity so their
  // overlay frames stay mounted across `activeTree` recomputes.
  const activeCells = createMemo(() => {
    const map = activeRectMap();
    return runtimeLayoutStore.cells.filter((c) => map.has(c.id));
  });
  timeMemoSettle("project-switch:active", activeCells);

  // Maximize is global runtime state but must only affect the active project's
  // view. If the maximized pane isn't in the current project's active cells,
  // treat it as "no maximize" for render purposes — without clearing the
  // signal, so switching back to that project restores the maximized state.
  const effectiveMaximizedPaneId = createMemo<string | null>(() => {
    const id = maximizedPaneId();
    if (!id) return null;
    return activeCells().some((c) => c.id === id) ? id : null;
  });
  const crossProjectMode = createMemo(() => crossProjectViewMode());

  const projectedSessionIds = createMemo<string[]>(() => {
    const mode = crossProjectMode();
    if (mode === null) return [];

    return listCrossProjectHarnessSessions(mode)
      .filter((terminal) => terminal.project_slug !== null)
      .map((terminal) => terminal.session_id);
  });
  timeMemoSettle(() => {
    const mode = crossProjectMode();
    return mode ? `filter-click:${mode}` : "filter-click:inactive";
  }, projectedSessionIds);

  const projectedRectMap = createMemo<ReadonlyMap<string, Rect>>(() => {
    const mode = crossProjectMode();
    if (mode === null) return new Map();
    setCrossProjectProjectionCacheMaxSize(Math.max(16, projectStore.items.length * 4));
    return getCrossProjectProjection({
      mode,
      orderedIds: projectedSessionIds(),
    }).rects;
  });

  // Panes registered in the store but not in the BSP tree — minimized
  // harnesses living in the dock. Feed them into the surface projector so
  // their pane stays mounted across the in-tree → off-tree transition
  // (parking keeps it mounted too). Geometry is null; the surface layer hides
  // them.
  const offTreePanes = createMemo(() => {
    const inTreeIds = new Set(runtimeLayoutStore.cells.map((c) => c.id));
    const mins = minimizedPaneIds();
    const out = [];
    for (const pane of Object.values(runtimeLayoutStore.panes)) {
      if (!mins.has(pane.id)) continue;
      if (inTreeIds.has(pane.id)) continue;
      out.push(pane);
    }
    return out;
  });

  // Minimized panes shown in the dock, scoped to the active project + the
  // sidebar's worktree scope — exactly mirroring `pruneTreeByScope` for the
  // in-tree grid, so a minimized chip obeys the same visibility rule as the
  // pane it came from. Project-less shells stay global (visible in every
  // project's dock), like un-minimized shells in the grid. The unscoped
  // `offTreePanes()` still feeds `projectTerminalSurfaces` below, so every
  // minimized session keeps its pane mounted across project switches.
  const scopedMinimizedPanes = createMemo(() => {
    const slug = activeProjectSlug();
    const scope = activeScope();
    const mainPath = activeMainPath();
    return offTreePanes().filter(
      (p) =>
        p.projectSlug === undefined ||
        (p.projectSlug === slug && matchesWorktreeScope(scope, p.worktreeId, mainPath)),
    );
  });

  const terminalSurfaces = createMemo<TerminalSurfaceDescriptor[]>(() =>
    projectTerminalSurfaces({
      cells: runtimeLayoutStore.cells,
      offTreePanes: offTreePanes(),
      activeRectMap: activeRectMap(),
      minimizedPaneIds: minimizedPaneIds(),
      crossProjectMode: crossProjectMode(),
      projectedSessionIds: projectedSessionIds(),
      projectedRectMap: projectedRectMap(),
      terminalById: terminalStore.byId,
      // NO focused-pane input: focus is derived per host inside
      // `<TerminalSurfaceHost>` so a pane click can't rebuild every
      // descriptor in the app.
      maximizedPaneId: effectiveMaximizedPaneId(),
      // Live drag preview: route the cells to their projected rects so the
      // surfaces reflow in lockstep with the native panes.
      previewRectMap: previewCellMap(),
    }),
  );

  type SpawnKind = "shell" | "claude-code" | "codex" | "opencode";
  const [availableKinds] = createResource<SpawnKind[]>(async () => {
    try {
      const report = await invoke<{ harnesses: { kind: SpawnKind; found: boolean }[] }>(
        "harnesses_check",
      );
      const found = report.harnesses.filter((h) => h.found).map((h) => h.kind);
      return ["shell", ...found.filter((k) => k !== "shell")];
    } catch {
      return ["shell", "claude-code", "codex", "opencode"];
    }
  });

  const canSpawnKind = (kind: SpawnKind): boolean => kind === "shell" || !!activeProjectSlug();

  // Pane-scoped hotkeys registered via the keymap provider.
  onMount(() => {
    const unregs: Array<() => void> = [];

    for (let i = 1; i <= 9; i++) {
      const n = i;
      unregs.push(keymap.register(`focus-pane-${n}`, () => focusPaneByIndex(n)));
    }
    unregs.push(keymap.register("cycle-focus-forward", () => cycleFocus("forward")));
    unregs.push(keymap.register("cycle-focus-back", () => cycleFocus("back")));
    unregs.push(
      keymap.register("maximize-pane", () => {
        const id = focusedPaneId();
        if (id) toggleMaximize(id);
      }),
    );
    unregs.push(
      keymap.register("reset-harness", () => {
        const paneId = focusedPaneId();
        if (!paneId) return;
        const pane = runtimeLayoutStore.panes[paneId];
        if (!pane || pane.kind === "empty") return;
        const activeTab = pane.tabs.find((t) => t.id === pane.activeTabId);
        if (!activeTab?.sessionId) return;
        window.dispatchEvent(
          new CustomEvent<TerminalSelfHealDetail>(TERMINAL_SELF_HEAL_EVENT, {
            detail: {
              cellId: paneId,
              tabId: activeTab.id,
              sessionId: activeTab.sessionId,
            },
          }),
        );
      }),
    );
    unregs.push(
      keymap.register("new-tab-same-harness", () => {
        const paneId = focusedPaneId();
        if (!paneId) return;
        const pane = runtimeLayoutStore.panes[paneId];
        if (!pane || pane.kind === "empty") return;
        const activeTab = pane.tabs.find((t) => t.id === pane.activeTabId);
        addCellTab(paneId, {
          projectSlug: activeTab?.projectSlug ?? pane.projectSlug,
          worktreeId: activeTab?.worktreeId ?? pane.worktreeId,
        });
      }),
    );

    // ---- Pane management via keyboard (Contract A action-ids) ----------
    //
    // Splits dispatch the SAME `raum:spawn-requested` event the top-row and
    // drag-spawn use, inheriting the focused pane's kind/project/worktree so
    // the new pane is a sibling of the same harness. The store's
    // `splitFocusedOrRoot` chooses the axis (longer side); the explicit
    // right/down ids exist for muscle-memory parity with tmux/VSCode even
    // though the resulting axis is the store's call. Focus/move/resize route
    // straight to the STORE directional helpers (Contract B).

    /** Re-spawn a sibling of the focused pane in an explicit direction. The
     *  `splitDirection` rides the spawn event so `splitFocusedOrRoot` forces a
     *  genuine horizontal ("right") vs. vertical ("bottom") split rather than
     *  the balanced aspect-ratio heuristic. Shell panes (no project) still
     *  split fine. */
    function spawnSiblingOfFocused(splitDirection: "right" | "bottom"): void {
      const paneId = focusedPaneId();
      if (!paneId) return;
      const pane = runtimeLayoutStore.panes[paneId];
      if (!pane || pane.kind === "empty") return;
      const activeTab = pane.tabs.find((t) => t.id === pane.activeTabId);
      window.dispatchEvent(
        new CustomEvent("raum:spawn-requested", {
          detail: {
            kind: pane.kind,
            projectSlug: activeTab?.projectSlug ?? pane.projectSlug,
            worktreeId: activeTab?.worktreeId ?? pane.worktreeId,
            splitDirection,
          },
        }),
      );
    }

    unregs.push(keymap.register("split-pane-right", () => spawnSiblingOfFocused("right")));
    unregs.push(keymap.register("split-pane-down", () => spawnSiblingOfFocused("bottom")));

    // Run the focused agent's suggested commands: the card's highlighted
    // action (`lib/suggestedCommands.ts`).
    unregs.push(
      keymap.register("run-suggested-commands", () => {
        const paneId = focusedPaneId();
        if (!paneId) return;
        const pane = runtimeLayoutStore.panes[paneId];
        const tab = pane?.tabs.find((t) => t.id === pane.activeTabId);
        if (!pane || !tab?.sessionId) return;
        runSuggestedDefault({
          sessionId: tab.sessionId,
          cellId: pane.id,
          projectSlug: tab.projectSlug ?? pane.projectSlug,
          worktreeId: tab.worktreeId ?? pane.worktreeId,
        });
      }),
    );

    unregs.push(
      keymap.register("close-pane", () => {
        const paneId = focusedPaneId();
        if (!paneId) return;
        const pane = runtimeLayoutStore.panes[paneId];
        // Mirror the header close: kill the live sessions before collapsing
        // the tree so we don't orphan tmux sessions (session-visibility
        // invariant — every live session must stay user-closable).
        if (pane) {
          for (const tab of pane.tabs) requestTerminalKill(tab.sessionId, "close-pane");
        }
        removeCell(paneId);
      }),
    );

    unregs.push(
      keymap.register("minimize-pane", () => {
        const paneId = focusedPaneId();
        if (paneId) minimizePane(paneId);
      }),
    );

    unregs.push(keymap.register("focus-pane-left", () => focusByDirection("left")));
    unregs.push(keymap.register("focus-pane-right", () => focusByDirection("right")));
    unregs.push(keymap.register("focus-pane-up", () => focusByDirection("up")));
    unregs.push(keymap.register("focus-pane-down", () => focusByDirection("down")));

    unregs.push(keymap.register("move-pane-left", () => movePaneDirectional("left")));
    unregs.push(keymap.register("move-pane-right", () => movePaneDirectional("right")));
    unregs.push(keymap.register("move-pane-up", () => movePaneDirectional("up")));
    unregs.push(keymap.register("move-pane-down", () => movePaneDirectional("down")));

    // Grow/shrink nudge the focused pane's divider. "grow" pushes the
    // trailing edge outward (right/down); "shrink" pulls it inward. The
    // STORE helper resolves which divider belongs to the focused pane.
    unregs.push(keymap.register("grow-pane", () => nudgeFocusedDivider("right")));
    unregs.push(keymap.register("shrink-pane", () => nudgeFocusedDivider("left")));

    unregs.push(
      keymap.register("undo-layout", () => {
        // Gate the toast on the actual result so it never lies: undoLayout()
        // returns false when the history stack is empty (nothing was
        // restored). The change is otherwise silent (panes just reflow), so
        // the toast anchors the gesture. Matches the worktree/merge pattern.
        if (!undoLayout()) return;
        toast("Layout restored", { description: "Undid the last pane change." });
      }),
    );

    onCleanup(() => {
      for (const fn of unregs) fn();
    });
  });

  onMount(() => {
    function onKey(ev: KeyboardEvent): void {
      if (ev.key === "Escape" && crossProjectViewMode() !== null) {
        ev.preventDefault();
        setCrossProjectViewMode(null);
      }
    }
    window.addEventListener("keydown", onKey);
    onCleanup(() => window.removeEventListener("keydown", onKey));
  });

  // New-terminal spawn: split the focused pane along its longer axis, or
  // seed the tree if empty. Never redistributes the existing layout.
  onMount(() => {
    function onSpawn(ev: Event) {
      const detail = (
        ev as CustomEvent<{
          kind: CellKind;
          projectSlug?: string;
          worktreeId?: string;
          splitDirection?: "right" | "bottom";
          initialPrompt?: string;
          promptAuthor?: PromptAuthor;
          modelOverride?: { model: string; effort?: string };
        }>
      ).detail;
      if (!detail || !detail.kind || detail.kind === "empty") return;
      if (detail.kind !== "shell" && !detail.projectSlug) return;

      const id = nextCellId();
      const tabId = nextTabId();
      const newPane: PaneContent = {
        id,
        kind: detail.kind,
        // `initialPrompt` / `modelOverride` (set e.g. by the sidebar
        // Commit & push button) are forwarded to `terminal_spawn` so the
        // harness launches pre-loaded with a task at the requested tier.
        tabs: [
          {
            id: tabId,
            initialPrompt: detail.initialPrompt,
            promptAuthor: detail.promptAuthor,
            modelOverride: detail.modelOverride,
          },
        ],
        activeTabId: tabId,
        projectSlug: detail.projectSlug,
        worktreeId: detail.worktreeId,
      };
      // `splitDirection` (set by the keyboard split-right/split-down actions)
      // forces the orientation; spawns without it keep the balanced heuristic.
      splitFocusedOrRoot(newPane, detail.splitDirection);
      setFocusedPaneId(id);
      // Drop maximize when a new pane appears — the user just asked for a new
      // terminal to type in, so they want to see (and reach) it.
      clearMaximize();
    }
    window.addEventListener("raum:spawn-requested", onSpawn);
    onCleanup(() => window.removeEventListener("raum:spawn-requested", onSpawn));
  });

  // Pane entrance: mark cells that just joined the layout so the native pane,
  // its overlay frame and its surface play `pane-enter`. Diffed over ALL cells (not the active project's)
  // so switching projects never reads as panes being "added". Held off until
  // the saved layout has rehydrated — a restored grid appears in place.
  const paneEnterTracker = createPaneEnterTracker();
  createEffect(() => {
    const ids = runtimeLayoutStore.cells.map((c) => c.id);
    paneEnterTracker.update(ids, untrack(activeLayoutHydrationSettled));
  });
  onCleanup(() => paneEnterTracker.dispose());

  // Window-resize 1:1: stamp `window-resize-active` on the grid root while
  // the OS window is mid-resize so styles.css zeroes the `.leaf-frame`
  // position transition (panes track the new geometry instead of lagging it).
  onMount(() => {
    const teardown = installWindowResizeClass(() => rootEl());
    onCleanup(teardown);
  });

  function findLayoutOwner(
    sessionId: string,
  ): { cellId: string; tabId: string; projectSlug?: string; worktreeId?: string } | null {
    for (const cell of runtimeLayoutStore.cells) {
      for (const tab of cell.tabs) {
        if (tab.sessionId !== sessionId) continue;
        return {
          cellId: cell.id,
          tabId: tab.id,
          projectSlug: tab.projectSlug ?? cell.projectSlug,
          worktreeId: tab.worktreeId ?? cell.worktreeId,
        };
      }
    }
    return null;
  }

  onMount(() => {
    function onTerminalFocusRequested(ev: Event): void {
      const sessionId = (ev as CustomEvent<{ sessionId?: string }>).detail?.sessionId;
      if (!sessionId) return;

      const owner = findLayoutOwner(sessionId);
      // Not in the grid (a dock orphan, say): nothing to select.
      if (!owner) return;
      // Put the pane back in the tree FIRST: the activation helper validates
      // the target against the scoped projection, which only sees in-tree
      // cells.
      if (minimizedPaneIds().has(owner.cellId)) restorePane(owner.cellId);
      if (!owner.projectSlug) {
        // Project-less shell: visible in every project's grid, so plain focus
        // — there is no project/scope to activate.
        setActiveTabId(owner.cellId, owner.tabId);
        setFocusedPaneId(owner.cellId);
        setCrossProjectViewMode(null);
        return;
      }
      // A pinned worktree scope that doesn't contain the target would prune it
      // straight back out, so widen to the owner's worktree. An "all" scope
      // (the default) already shows every cell — leave the user's pin alone.
      // A pane without a stored worktree id lives in the main worktree (the
      // scope prune's fallback bucket), so compare against the project root
      // rather than treating it as "fits any pin".
      const pinned = activeWorktreeStore.byProject[owner.projectSlug];
      const ownerWorktree = owner.worktreeId ?? projectBySlug().get(owner.projectSlug)?.rootPath;
      activateView({
        projectSlug: owner.projectSlug,
        scope:
          ownerWorktree && pinned?.mode === "worktree" && pinned.path !== ownerWorktree
            ? { mode: "worktree", path: ownerWorktree }
            : undefined,
        cellId: owner.cellId,
        tabId: owner.tabId,
        crossProjectMode: null,
        source: "notification",
      });
    }

    window.addEventListener("terminal-focus-requested", onTerminalFocusRequested);
    onCleanup(() =>
      window.removeEventListener("terminal-focus-requested", onTerminalFocusRequested),
    );
  });

  function onRestoreFromDock(cellId: string): void {
    // Put the pane back in the tree FIRST: the activation helper validates the
    // target against the scoped projection, which only sees in-tree cells.
    restorePane(cellId);
    const slug = runtimeLayoutStore.panes[cellId]?.projectSlug ?? activeProjectSlug();
    if (slug) activateView({ projectSlug: slug, cellId, source: "dock" });
    else setFocusedPaneId(cellId);
  }

  // The tree the native grid draws and its dividers belong to: the preview
  // while a drag rests on a zone, so dividers reflow with the panes. Falls
  // back to the real tree.
  const renderTree = createMemo<LayoutNode | null>(() => previewTree() ?? activeTree());

  // NATIVE GRID (`lib/nativeGrid.ts`, `native/PLAN.md`). It draws every
  // pane's frame, header, tabs and dividers, and a terminal for every tab
  // with a session, from a snapshot of this grid, and hands the user's
  // gestures back through the store calls. The surfaces, the in-pane
  // overlays and the empty states stay web.
  const viewKey = (): string => {
    const scope = activeScope();
    return `${activeProjectSlug() ?? ""}|${scope.mode === "worktree" ? scope.path : "*"}`;
  };
  useNativeGrid({
    root: rootEl,
    surfaces: terminalSurfaces,
    tree: renderTree,
    // The landing the grid shows right now, if `renderTree` is a preview.
    preview: () => (previewTree() ? externalDragPreview() : null),
    maximized: effectiveMaximizedPaneId,
    crossProjectMode,
    viewKey,
  });
  // A web element that takes keys gets the keyboard from a grid terminal, and
  // gives it back when it goes (`keyboardHandoff.ts`).
  onMount(() => onCleanup(installKeyboardHandoff()));

  // What the tab menu sits at window coordinates over (`tab-menu.tsx`): the
  // view, where each pane is drawn and the grid's box. It closes when it
  // changes. The box is measured, since the sidebar or
  // the window moves the grid without touching the layout.
  const [rootBox, setRootBox] = createSignal("");
  createEffect(() => {
    const root = rootEl();
    if (!root) return;
    const measure = (): void => {
      const r = root.getBoundingClientRect();
      setRootBox(`${r.left},${r.top},${r.width},${r.height}`);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(root);
    window.addEventListener("resize", measure);
    onCleanup(() => {
      observer.disconnect();
      window.removeEventListener("resize", measure);
    });
  });
  const tabMenuPlacement = createMemo((): string => {
    const view = crossProjectMode() ?? viewKey();
    const rects = Array.from(previewCellMap() ?? activeRectMap(), ([id, r]) => {
      return `${id}:${r.x},${r.y},${r.w},${r.h}`;
    }).join(";");
    return `${view}|${effectiveMaximizedPaneId() ?? ""}|${rects}|${rootBox()}`;
  });

  // Empty-state branching for the active-project view (cross-project mode has
  // its own "no matching sessions" message and is excluded here).
  //
  //   1. Hydration attempt NOT settled → skeleton. A saved layout rehydrates
  //      from TOML on cold boot; until the attempt finishes we don't yet know
  //      if there are panes, so showing the "spawn a harness" empty-state would
  //      flash "no terminals" for a frame and then snap to the restored grid.
  //      A faint skeleton holds the space instead. We gate on
  //      `activeLayoutHydrationSettled()` (flips on EVERY exit — success,
  //      empty, timeout, corrupt) rather than `didActiveLayoutHydrate()`
  //      (which stays false on failed reads), so the skeleton always resolves
  //      instead of hanging forever after a corrupt/timed-out boot (Contract B).
  //   2. Settled, zero cells, ZERO projects → first-run CTA ("Add a project").
  //      The disabled harness buttons are useless with no project to spawn into.
  //   3. Settled, zero cells, projects EXIST → the harness spawn grid (some
  //      buttons may be disabled if no project is active, but the user has a
  //      project to activate).
  const isEmptyActiveView = createMemo(
    () => crossProjectMode() === null && activeCells().length === 0,
  );
  const showSkeleton = createMemo(() => isEmptyActiveView() && !activeLayoutHydrationSettled());
  const showFirstRunCta = createMemo(
    () => isEmptyActiveView() && activeLayoutHydrationSettled() && projectStore.items.length === 0,
  );
  const showSpawnGrid = createMemo(
    () => isEmptyActiveView() && activeLayoutHydrationSettled() && projectStore.items.length > 0,
  );

  return (
    <div class="flex h-full w-full flex-col">
      {/* The grid has no surface of its own: it is painted with the same
        `bg-canvas` as the top-row, sidebar and dock, and panes float on it
        as cards. The gutter around and between panes comes from
        `--pane-gap` (see styles.css), not from a tinted tray. */}
      <div class="flex-1 min-h-0 overflow-hidden bg-canvas">
        <div
          class="relative h-full w-full overflow-hidden"
          classList={{ "maximize-anim": maximizeAnim() }}
          ref={setRootEl}
          data-dnd-root="true"
        >
          {/* HYDRATION SKELETON — faint pane outlines while the saved layout
              is still rehydrating, so a restored grid never flashes the
              "spawn a harness" empty-state on cold boot. */}
          <Show when={showSkeleton()}>
            <div
              class="absolute inset-2 z-10 grid grid-cols-2 grid-rows-2 gap-2"
              aria-hidden="true"
            >
              <div class="grid-skeleton-pane" />
              <div class="grid-skeleton-pane" />
              <div class="grid-skeleton-pane" />
              <div class="grid-skeleton-pane" />
            </div>
          </Show>

          {/* FIRST-RUN CTA — no projects exist yet, so disabled harness
              buttons would be a dead end. Offer the one action that unblocks
              everything: add a project. */}
          <Show when={showFirstRunCta()}>
            <div class="absolute inset-0 z-10 grid place-items-center">
              <div class="flex max-w-sm flex-col items-center gap-4 px-6 text-center">
                <FolderIcon class="size-9 text-foreground-subtle" />
                <div class="flex flex-col gap-1">
                  <span class="text-sm font-medium text-foreground">No projects yet</span>
                  <span class="text-xs text-foreground-subtle">
                    Add a git repository to start spawning agent harnesses.
                  </span>
                </div>
                <button
                  type="button"
                  class="focus-ring flex items-center gap-2 rounded-lg bg-primary px-4 py-2 text-sm font-medium text-primary-foreground transition-colors duration-[var(--motion-base)] ease-[var(--motion-ease)] hover:bg-primary/90"
                  onClick={() => {
                    // top-row owns the Add-Project modal and listens for this
                    // event to open it (see top-row's onMount handler).
                    window.dispatchEvent(new CustomEvent("raum:add-project-requested"));
                  }}
                >
                  <PlusGlyph />
                  Add a project
                </button>
              </div>
            </div>
          </Show>

          {/* HARNESS SPAWN GRID — projects exist but no panes in this view.
              Buttons that need a project are disabled until one is active. */}
          <Show when={showSpawnGrid()}>
            <div
              class="absolute inset-0 z-10 grid h-full w-full gap-[var(--pane-gap)] p-[calc(var(--pane-gap)/2)]"
              style={{
                "grid-template-columns": `repeat(${Math.min(availableKinds()?.length ?? 1, 2)}, 1fr)`,
              }}
            >
              <For each={availableKinds() ?? []}>
                {(kind) => {
                  const Icon = HARNESS_ICONS[kind];
                  const disabled = () => !canSpawnKind(kind);
                  return (
                    <button
                      type="button"
                      class="group flex flex-col items-center justify-center gap-3 rounded-[var(--pane-radius)] border border-[var(--pane-border)] bg-terminal-bg text-foreground-dim shadow-[var(--pane-shadow)] transition-[color,border-color,box-shadow] duration-[var(--motion-base)] ease-[var(--motion-ease)] hover:border-[var(--pane-border-focus)] hover:text-foreground hover:shadow-[var(--pane-shadow-focus)] disabled:cursor-not-allowed disabled:opacity-50 disabled:hover:border-[var(--pane-border)] disabled:hover:text-foreground-dim disabled:hover:shadow-[var(--pane-shadow)]"
                      disabled={disabled()}
                      title={disabled() ? "Add a project before spawning a harness" : undefined}
                      onClick={() => {
                        if (disabled()) return;
                        const slug = activeProjectSlug();
                        window.dispatchEvent(
                          new CustomEvent("raum:spawn-requested", {
                            detail: {
                              kind,
                              projectSlug: slug,
                              worktreeId: slug ? resolveSpawnWorktree(slug) : undefined,
                            },
                          }),
                        );
                      }}
                    >
                      <Icon class="size-7 transition-transform group-hover:scale-110" />
                      <span class="text-[11px] uppercase tracking-widest">{KIND_LABELS[kind]}</span>
                    </button>
                  );
                }}
              </For>
            </div>
          </Show>

          <Show when={crossProjectMode() !== null && projectedSessionIds().length === 0}>
            <div class="absolute inset-0 grid place-items-center text-sm text-foreground-subtle">
              No matching sessions across your projects.
            </div>
          </Show>

          <TerminalSurfaceLayer surfaces={terminalSurfaces()} />

          <Show when={crossProjectMode() === null}>
            <Show when={activeCells().length > 0}>
              <div class="pane-overlay-layer absolute inset-0">
                <For each={activeCells()}>
                  {(cell) => {
                    // The rect the pane is drawn at: its drag preview rect while
                    // a drag previews a landing, else its committed scoped rect.
                    const placed = createMemo(() => {
                      const rect =
                        previewCellMap()?.get(cell.id) ?? activeRectMap().get(cell.id) ?? null;
                      if (!rect) return cell;
                      return { ...cell, x: rect.x, y: rect.y, w: rect.w, h: rect.h };
                    });
                    return (
                      <PaneOverlayFrame
                        cell={placed()}
                        maximizedPaneId={effectiveMaximizedPaneId()}
                      />
                    );
                  }}
                </For>
              </div>
            </Show>

            {/* The review chips sit between linked panes; with one pane
                filling the canvas there is no edge between two of them. */}
            <Show when={effectiveMaximizedPaneId() === null}>
              <ReviewBracesLayer />
            </Show>
          </Show>
        </div>
      </div>
      <Dock minimizedPanes={scopedMinimizedPanes()} onRestore={onRestoreFromDock} />
      {/* The tab menu and rename field, opened by the native grid's tabs. */}
      <TabMenuHost placement={tabMenuPlacement} />
    </div>
  );
};
