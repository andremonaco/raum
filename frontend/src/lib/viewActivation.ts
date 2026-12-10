/**
 * Shared view-activation helper — the single path every ordinary navigation
 * entry point funnels through (project tab, worktree row / All scopes, pane
 * tab, dock chip, notification).
 *
 * Why it exists: each entry point used to fire its own loose sequence of
 * store writes (`setActiveProjectSlug` here, `setActiveTabId` + `setFocusedPaneId`
 * there, a bare `requestAnimationFrame(focus)` somewhere else). Each write is
 * its own reactive pass. This module commits the whole intent in ONE Solid
 * `batch` and hangs a monotonic navigation generation off it, so scheduled
 * work of a navigation that lost the race can recognise that and bow out.
 * The keyboard follows the focused pane by itself: the native grid hands it
 * to that pane's terminal when the focused pane changes.
 *
 * Dependency direction is one-way: this helper imports stores, stores never
 * import it. `crossProjectViewMode` lives here (rather than in `top-row.tsx`,
 * which re-exports it) purely so the activation batch can clear the
 * cross-project spotlight without a component → lib cycle.
 */

import { batch, createSignal, untrack } from "solid-js";

import { closeDoppelInbox } from "./doppelSpace";
import {
  beginNavigation,
  finishNavigation,
  markNavigation,
  type NavigationKind,
  type NavigationToken,
} from "./navigationDiagnostics";
import { getScopedProjection } from "./scopedProjection";
import { activeProjectSlug, projectBySlug, setActiveProjectSlug } from "../stores/projectStore";
import {
  focusedPaneId,
  layoutRev,
  runtimeLayoutStore,
  setActiveTabId,
  setFocusedPaneId,
} from "../stores/runtimeLayoutStore";
import { terminalStore } from "../stores/terminalStore";
import {
  ALL_WORKTREES_SCOPE,
  activeWorktreeStore,
  setActiveWorktree,
  setActiveWorktreeAll,
  type WorktreeScope,
} from "../stores/worktreeStore";

/**
 * Cross-project "spotlight" view. When non-null, raum paints only the panes
 * matching this mode (awaiting / completed / working) across every project.
 * `null` = normal single-project grid. Re-exported from `top-row.tsx`, which
 * is where every existing consumer imports it from.
 */
export type CrossProjectViewMode = "awaiting" | "completed" | "working";

const [crossProjectViewMode, setCrossProjectViewMode] = createSignal<CrossProjectViewMode | null>(
  null,
);
export { crossProjectViewMode, setCrossProjectViewMode };

/** Where the navigation came from. Diagnostics-only today; kept on the target
 *  so the forthcoming navigation recorder has a source to attribute. */
export type ActivationSource = "mouse" | "keyboard" | "dock" | "notification" | "native";

export interface ActivationTarget {
  projectSlug: string;
  /**
   * Omitted = keep whatever scope the project already had (project-tab
   * clicks restore the user's last worktree choice). An explicit
   * `{ mode: "all" }` is a deliberate All-Worktrees selection and is NOT the
   * same as omitting the field.
   */
  scope?: WorktreeScope;
  /** Explicit grid cell to focus. Ignored when it isn't in the target scope. */
  cellId?: string;
  /** Explicit tab within `cellId` to activate. */
  tabId?: string;
  /** Resolve cell + tab from a live session instead (dock / notification). */
  sessionId?: string;
  /**
   * When present, also set the cross-project spotlight inside the same batch
   * (`null` leaves it, which is what a normal project/tab click wants).
   * Omitted leaves the spotlight untouched.
   */
  crossProjectMode?: CrossProjectViewMode | null;
  source: ActivationSource;
}

// ---- navigation generation -------------------------------------------------

let navigationGeneration = 0;

/** Monotonic id of the most recent activation. Scheduled work captured under
 *  an older value has been superseded and must abort. */
export function currentNavigationGeneration(): number {
  return navigationGeneration;
}

// ---- per-scope focus memory ------------------------------------------------
//
// Runtime-only (design: "runtime-only scope focus history is sufficient
// initially"). Keyed on project slug + scope so returning to a view lands on
// the pane the user left it on, per worktree rather than per project.

const lastFocusByScope = new Map<string, string>();

function scopeKey(slug: string, scope: WorktreeScope): string {
  return `${slug}|${scope.mode === "all" ? "*" : scope.path}`;
}

function scopeFor(slug: string): WorktreeScope {
  return activeWorktreeStore.byProject[slug] ?? ALL_WORKTREES_SCOPE;
}

// ---- target resolution -----------------------------------------------------

function ownerOfSession(sessionId: string): { cellId: string; tabId: string } | null {
  for (const pane of Object.values(runtimeLayoutStore.panes)) {
    for (const tab of pane.tabs) {
      if (tab.sessionId === sessionId) return { cellId: pane.id, tabId: tab.id };
    }
  }
  return null;
}

/** Cells visible in `(slug, scope)`, in projected order. Reuses the scoped
 *  projection cache — the existing `(project, scope) → cells` index — so a
 *  repeat activation of an unchanged layout is a map lookup, not a tree walk. */
function visibleCellIds(slug: string, scope: WorktreeScope): ReadonlyMap<string, unknown> {
  return getScopedProjection({
    layoutRev: layoutRev(),
    tree: runtimeLayoutStore.tree,
    panes: runtimeLayoutStore.panes,
    slug,
    scope,
    mainPath: projectBySlug().get(slug)?.rootPath,
  }).rects;
}

/**
 * Pick the cell to focus: the caller's explicit choice when it is actually in
 * the target scope, else the remembered one for that scope if it still is,
 * else the first eligible cell in projected order — preferring one whose
 * active tab has a live session, so a scope whose remembered pane was closed
 * still lands on a working terminal. Returns `null` for an empty scope, which
 * produces no focus attempt at all.
 */
function resolveCell(
  slug: string,
  scope: WorktreeScope,
  wantCellId: string | undefined,
): string | null {
  const cells = visibleCellIds(slug, scope);
  if (wantCellId && cells.has(wantCellId)) return wantCellId;

  const remembered = lastFocusByScope.get(scopeKey(slug, scope));
  if (remembered && cells.has(remembered)) return remembered;

  let firstEligible: string | null = null;
  for (const id of cells.keys()) {
    const pane = runtimeLayoutStore.panes[id];
    if (!pane || pane.kind === "empty") continue;
    firstEligible ??= id;
    const activeTab = pane.tabs.find((t) => t.id === pane.activeTabId);
    if (activeTab?.sessionId && terminalStore.byId[activeTab.sessionId]) return id;
  }
  return firstEligible;
}

// ---- diagnostics -----------------------------------------------------------

function scheduleFrame(cb: () => void): void {
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(cb);
  else setTimeout(cb, 0);
}

/**
 * One record per user intent. The native grid publishes the new focused pane
 * in the next animation frame and hands that pane's terminal the keyboard, so
 * the record settles in the frame after the selection committed:
 * `focus-ready`, then `complete`. A callback of an older activation finds a
 * newer generation and does nothing (the recorder already superseded its
 * record).
 */
function scheduleFocusSettle(generation: number, token: NavigationToken): void {
  scheduleFrame(() => {
    if (generation !== navigationGeneration) return;
    markNavigation(token, "focus-ready");
    finishNavigation(token, "complete");
  });
}

/** Which axis of the view the user actually moved. */
function navigationKind(
  slug: string,
  scope: WorktreeScope,
  cellId: string | null,
  tabId: string | undefined,
): NavigationKind {
  if (slug !== activeProjectSlug()) return "project";
  if (scopeKey(slug, scope) !== scopeKey(slug, scopeFor(slug))) return "worktree";
  if (cellId && (cellId !== focusedPaneId() || (tabId && tabId !== activeTabIdOf(cellId)))) {
    return "tab";
  }
  return "pane-focus";
}

function activeTabIdOf(cellId: string): string | undefined {
  return runtimeLayoutStore.panes[cellId]?.activeTabId;
}

// ---- activation ------------------------------------------------------------

/**
 * Commit one navigation intent. Returns the navigation generation it claimed
 * so callers can correlate diagnostics with the scheduled focus.
 */
export function activateView(target: ActivationTarget): number {
  return untrack(() => {
    const generation = ++navigationGeneration;

    // Remember where focus sat in the OUTGOING view before we leave it. Doing
    // it here rather than subscribing to `focusedPaneId` catches focus moves
    // that never went through this helper (keyboard cycling, directional
    // focus) without a single extra reactive consumer.
    rememberCurrentFocus();

    const slug = target.projectSlug;
    const scope = target.scope ?? scopeFor(slug);

    const owner = target.sessionId ? ownerOfSession(target.sessionId) : null;
    const wantCellId = target.cellId ?? owner?.cellId;
    const cellId = resolveCell(slug, scope, wantCellId);
    const wantTabId = target.tabId ?? (owner && owner.cellId === cellId ? owner.tabId : undefined);
    const tabId = cellId === wantCellId ? wantTabId : undefined;

    const token = beginNavigation(navigationKind(slug, scope, cellId, tabId), target.source, {
      projectSlug: slug,
      // Mode only: a worktree path is a filesystem path, and diagnostics
      // payloads carry opaque ids, never paths or names.
      scopeKey: scope.mode === "all" ? "*" : "worktree",
      cellId: cellId ?? undefined,
      tabId,
      sessionId: target.sessionId,
    });
    markNavigation(token, "handler");

    batch(() => {
      // Going to a project, worktree or pane leaves doppel's space.
      closeDoppelInbox();
      setActiveProjectSlug(slug);
      if (target.scope) {
        if (target.scope.mode === "all") setActiveWorktreeAll(slug);
        else setActiveWorktree(slug, target.scope.path);
      }
      if (target.crossProjectMode !== undefined) setCrossProjectViewMode(target.crossProjectMode);
      if (cellId) {
        if (tabId) setActiveTabId(cellId, tabId);
        setFocusedPaneId(cellId);
        lastFocusByScope.set(scopeKey(slug, scope), cellId);
      }
    });
    markNavigation(token, "selection-committed");

    // An empty scope focuses nothing, so settle the record here or it would
    // sit in flight until it expired.
    if (cellId) scheduleFocusSettle(generation, token);
    else finishNavigation(token, "complete");
    return generation;
  });
}

function rememberCurrentFocus(): void {
  const slug = activeProjectSlug();
  const cellId = focusedPaneId();
  if (!slug || !cellId) return;
  lastFocusByScope.set(scopeKey(slug, scopeFor(slug)), cellId);
}

export function __resetViewActivationForTests(): void {
  navigationGeneration = 0;
  lastFocusByScope.clear();
  setCrossProjectViewMode(null);
}
