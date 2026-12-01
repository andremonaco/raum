/**
 * Native grid — the web side of `native/PLAN.md` (backend
 * `src-tauri/src/native_term.rs`).
 *
 * When the native library has the grid (`native_grid_available`), one native
 * view layered over the window draws every pane's frame, header, tabs and
 * dividers, and the body of every agent pane (a Ghostty terminal fed straight
 * from tmux). This module:
 *
 *   - builds the grid snapshot (contracts 1, 4 and 5) from the layout store,
 *     the terminal surface projection, the divider geometry, agent state, the
 *     file-drop and review-link state, the drag preview and the theme's CSS
 *     variables, and publishes it coalesced to one per animation frame
 *     (`useNativeGrid`);
 *   - turns the grid's events (contracts 3, 4 and 5) into the same store calls
 *     the web header, tabs, dividers and drag-and-drop make — a native drag
 *     that settles on a zone shows the web drag's landing preview
 *     (`paneDnD.ts` `setExternalDragPreview`);
 *   - reports the web elements painted over the grid (menus, dialogs,
 *     tooltips, in-pane overlays) so the grid cuts them out.
 *
 * The web layout store stays the owner of layout state. While the grid is
 * active the web chrome and dividers are hidden by CSS keyed on one attribute,
 * `data-native-grid`, on the grid root — they stay in the DOM, so removing the
 * attribute restores them. Web pane bodies stay: shell panes are drawn by the
 * web terminal under the grid's transparent body, and agent panes keep an idle
 * web terminal that still owns spawn, reattach and recovery. A parked pane
 * (`surfaces.tsx`) loses both: its tabs go out with `nativeBody: false`, so
 * the grid destroys their terminals and the backend stops routing to them.
 *
 * Without the grid (no library, a library built before the grid, Linux, or
 * `localStorage["raum:native-term"] === "0"`) nothing here runs and the web
 * grid is untouched.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { batch, createEffect, createSignal, onCleanup, untrack, type Accessor } from "solid-js";
import { unwrap } from "solid-js/store";

import { pendingReviewPicker } from "../components/terminal-grid/review-picker-store";
import { startReview } from "../components/terminal-grid/review-spawn";
import { requestTerminalKill } from "../components/terminal-grid/utils";
import { agentStore, isAcknowledgedReactive, markAcknowledged } from "../stores/agentStore";
import type { AgentState } from "../stores/agentStore";
import { activeProjectSlug, projectColor } from "../stores/projectStore";
import { isReviewLinked } from "../stores/reviewLinkStore";
import {
  LAYOUT_UNIT,
  addCellTab,
  focusedPaneId,
  minimizePane,
  moveCellTab,
  movePaneToEdge,
  movePaneToRootEdge,
  nextCellId,
  removeCellTab,
  removePane,
  runtimeLayoutStore,
  setActiveTabId,
  setFocusedPaneId,
  setLastSnippet,
  setSplitRatiosByBoundary,
  setTabLabel,
  splitPane,
  toggleMaximize,
  upsertCell,
  type CellTab,
  type PaneContent,
} from "../stores/runtimeLayoutStore";
import { terminalStore } from "../stores/terminalStore";
import { kindDisplayLabel, type AgentKind } from "./agentKind";
import { dropTargetPaneId } from "./fileDrop";
import { WINDOW_RESIZE_ACTIVE_CLASS } from "./gridResizeClass";
import { leafIds, projectToRects, type Axis, type Direction, type LayoutNode } from "./layoutTree";
import {
  ROOT_TARGET,
  clearExternalDragPreview,
  externalDragPreview,
  sameDragPreview,
  setExternalDragPreview,
  type DragPreview,
} from "./paneDnD";
import { formatPromptPreview } from "./promptPreview";
import { resolveSpawnWorktree } from "./resolveSpawnWorktree";
import { resolveDisplayedTabLabel, resolveHarnessAutoLabel } from "./terminalTabLabel";
import type { TerminalSurfaceDescriptor } from "./terminalSurfaceProjection";
import { extractSnippet } from "./terminalSnippet";
import { getCurrentXtermTheme, subscribeThemeChange } from "./theme/themeController";
import { activateView, crossProjectViewMode } from "./viewActivation";
import { terminalFontSize } from "./xtermConfig";

// ---- contract 1 -------------------------------------------------------------

/** A rectangle in layout units (0..LAYOUT_UNIT on both axes of `bounds`). */
export interface LayoutRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** CSS pixels from the top-left of the window content. */
export interface GridBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type CubicBezier = [number, number, number, number];

export interface GridAnimate {
  durationMs: number;
  easing: CubicBezier;
}

export interface GridTab {
  id: string;
  sessionId: string | null;
  label: string;
  state: AgentState;
  unread: boolean;
  /** The grid draws this tab's body (a native terminal); false: web body. */
  nativeBody: boolean;
  /** Contract 4: the tab's tooltip text (the web tab tooltip's label and
   *  prompt preview, one per line). Absent when there is none. */
  tooltip?: string;
  /** Contract 4: double-click on the label edits it in place (`tab-rename`). */
  renamable?: boolean;
}

/** Contract 4: a pane's highlight state — the web's `.file-drop-target` and
 *  `.pane-review-linked` frames. */
export type GridHighlight = "file-drop" | "review-link";

export interface GridPane {
  id: string;
  rect: LayoutRect;
  kind: AgentKind;
  visible: boolean;
  activeTabId: string;
  tabs: GridTab[];
  /** Contract 4: the header's empty area and its tabs start drags. */
  draggable: boolean;
  /** Contract 4: absent when the pane is not highlighted. */
  highlight?: GridHighlight;
  /** Contract 5: the header shows the review button. Absent when false. */
  reviewable?: boolean;
}

export interface GridDivider {
  id: string;
  /** The line's orientation: a vertical line moves left/right. */
  orientation: "vertical" | "horizontal";
  /** Hit area, layout units. */
  rect: LayoutRect;
  path: number[];
  index: number;
}

export interface GridTheme {
  canvas: string;
  pane: string;
  paneSheen: string;
  border: string;
  borderFocused: string;
  header: string;
  headerBorder: string;
  headerText: string;
  headerTextMuted: string;
  headerFocused: string;
  headerTextFocused: string;
  headerTextMutedFocused: string;
  tabTextFocused: string;
  tabActive: string;
  tabHover: string;
  tabIdle: string;
  tabActiveFocused: string;
  tabHoverFocused: string;
  tabIdleFocused: string;
  accent: string;
  /** `--project-accent`: the file-drop target's ring and glow. */
  projectAccent: string;
  dividerIdle: string;
  danger: string;
  stateWorking: string;
  stateWaiting: string;
  stateCompleted: string;
  stateErrored: string;
  radius: number;
  headerHeight: number;
  headerDimOpacity: number;
  chromeFontFamily: string;
  chromeFontSize: number;
  terminal: TerminalAppearance;
}

/** Contract 5: a drag preview is showing. */
export interface GridDrag {
  /** The dragged pane; for a tab drag, the tab's pane. */
  source: string;
  /** A tab detach: the rect the pane the tab becomes would take. That pane
   *  is not in `panes`: the tab stays in its pane until the drop. */
  landing?: LayoutRect;
}

export interface GridSnapshot {
  generation: number;
  bounds: GridBounds;
  gap: number;
  maximized: string | null;
  focused: string | null;
  animate: GridAnimate | null;
  /** Contract 4: panes accept pane and tab drops. */
  dropTargets: boolean;
  /** Contract 5: absent when no drag preview is showing. */
  drag?: GridDrag;
  panes: GridPane[];
  dividers: GridDivider[];
  theme: GridTheme;
}

/** A pane as gathered from the stores, before the snapshot rules apply. */
export interface GridPaneInput {
  id: string;
  /** Null when the pane has never had geometry (minimized before first shown). */
  rect: LayoutRect | null;
  kind: AgentKind;
  visible: boolean;
  activeTabId: string;
  tabs: GridTab[];
  draggable?: boolean;
  highlight?: GridHighlight | null;
  reviewable?: boolean;
}

export interface GridSnapshotInput {
  generation: number;
  bounds: GridBounds;
  gap: number;
  maximized: string | null;
  focused: string | null;
  animate: GridAnimate | null;
  dropTargets?: boolean;
  /** The drag preview showing, if any (`GridSnapshot.drag`). */
  drag?: GridDrag | null;
  panes: readonly GridPaneInput[];
  dividers: readonly GridDivider[];
  theme: GridTheme;
}

export const FULL_RECT: LayoutRect = { x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT };

const round2 = (n: number): number => Math.round(n * 100) / 100;

function roundRect(r: LayoutRect): LayoutRect {
  return { x: round2(r.x), y: round2(r.y), w: round2(r.w), h: round2(r.h) };
}

/**
 * The contract-1 snapshot for plain inputs. Enforces the snapshot's own rules
 * so the native side never has to second-guess them:
 *
 *   - a pane is drawn only when it is `visible` and has geometry; one that has
 *     none yet keeps the full rect as a placeholder and stays hidden;
 *   - `activeTabId` names one of the pane's tabs (else its first);
 *   - a tab without a session never has a native body;
 *   - `maximized` / `focused` name a visible pane, else null;
 *   - there are no dividers while a pane is maximized (the web grid hides
 *     them too: nothing to resize when one pane fills the canvas);
 *   - a tab's `tooltip` is present only when it has text, and a pane's
 *     `highlight` only while the pane is shown;
 *   - a pane's `reviewable` is present only when true;
 *   - `drag` is present only while its source pane is shown.
 */
export function buildGridSnapshot(input: GridSnapshotInput): GridSnapshot {
  const panes: GridPane[] = [];
  for (const pane of input.panes) {
    if (pane.tabs.length === 0) continue;
    const activeTabId = pane.tabs.some((tab) => tab.id === pane.activeTabId)
      ? pane.activeTabId
      : pane.tabs[0].id;
    const visible = pane.visible && pane.rect !== null;
    const out: GridPane = {
      id: pane.id,
      rect: roundRect(pane.rect ?? FULL_RECT),
      kind: pane.kind,
      visible,
      activeTabId,
      tabs: pane.tabs.map((tab) => {
        const out: GridTab = {
          id: tab.id,
          sessionId: tab.sessionId,
          label: tab.label,
          state: tab.state,
          unread: tab.unread,
          nativeBody: tab.nativeBody && tab.sessionId !== null && tab.sessionId !== "",
          renamable: tab.renamable === true,
        };
        if (tab.tooltip) out.tooltip = tab.tooltip;
        return out;
      }),
      draggable: pane.draggable === true,
    };
    if (visible && pane.highlight) out.highlight = pane.highlight;
    if (pane.reviewable === true) out.reviewable = true;
    panes.push(out);
  }
  const shown = new Set(panes.filter((pane) => pane.visible).map((pane) => pane.id));
  const maximized = input.maximized !== null && shown.has(input.maximized) ? input.maximized : null;
  const focused = input.focused !== null && shown.has(input.focused) ? input.focused : null;
  const snapshot: GridSnapshot = {
    generation: input.generation,
    bounds: {
      x: round2(input.bounds.x),
      y: round2(input.bounds.y),
      width: round2(input.bounds.width),
      height: round2(input.bounds.height),
    },
    gap: input.gap,
    maximized,
    focused,
    animate: input.animate,
    dropTargets: input.dropTargets === true,
    panes,
    dividers:
      maximized === null
        ? input.dividers.map((divider) => ({ ...divider, rect: roundRect(divider.rect) }))
        : [],
    theme: input.theme,
  };
  if (input.drag && shown.has(input.drag.source)) {
    snapshot.drag = { source: input.drag.source };
    if (input.drag.landing) snapshot.drag.landing = roundRect(input.drag.landing);
  }
  return snapshot;
}

// ---- gathering panes ----------------------------------------------------------

export interface GridTabSource {
  id: string;
  sessionId?: string;
  label?: string;
  autoLabel?: string;
}

export interface GridPaneSource {
  id: string;
  kind: string;
  activeTabId: string;
  tabs: readonly GridTabSource[];
}

export interface CollectGridPanesArgs {
  /** The terminal surface projection (`projectTerminalSurfaces`). */
  surfaces: readonly TerminalSurfaceDescriptor[];
  /** `runtimeLayoutStore.panes`. */
  panes: Readonly<Record<string, GridPaneSource | undefined>>;
  crossProject: boolean;
  /** Whether agent terminals are drawn natively. */
  nativeBodies: boolean;
  /** Last rect each pane was shown at, for panes hidden now. */
  lastRects: ReadonlyMap<string, LayoutRect>;
  tabLabel: (tab: GridTabSource) => string;
  /** Label of a session that has no layout tab (cross-project orphan). */
  orphanLabel: (sessionId: string, kind: AgentKind) => string;
  sessionStatus: (sessionId: string) => { state: AgentState; unread: boolean };
  /** Sessions whose pane is parked (`surfaces.tsx`): no native body. */
  parked?: (sessionId: string) => boolean;
  /** The session's last prompt, as the web tab tooltip previews it. */
  lastPrompt?: (sessionId: string) => string | undefined;
  /** The tab a file drag is over (`fileDrop.ts` `dropTargetPaneId`). */
  fileDropTarget?: string | null;
  /** Whether the session is in a cross-harness review link. */
  reviewLinked?: (sessionId: string) => boolean;
}

/**
 * A tab's tooltip as the web shows it (`tab-tooltip.tsx`): the label (set in
 * uppercase there) over the prompt preview. Undefined when both are empty.
 */
export function tabTooltip(label: string, prompt: string | undefined): string | undefined {
  const lines = [label.trim().toUpperCase(), prompt?.trim() ?? ""].filter((line) => line !== "");
  return lines.length > 0 ? lines.join("\n") : undefined;
}

/**
 * Group the surface projection into grid panes. Every pane with a mounted
 * surface is included — visible or not — so a pane that is merely hidden
 * (another project in front, minimized) keeps its native terminal and coming
 * back is instant. A parked pane's tabs have no native body: the grid drops
 * their terminals until the pane is shown again. Geometry, visibility and
 * maximize come from the projection, which already folds in the drag preview,
 * the cross-project spotlight and minimize.
 *
 * Interaction follows the web chrome: layout panes drag and their tabs rename
 * in the project view; the cross-project spotlight (`projected-frame.tsx`)
 * does neither. Highlights mirror `leaf-frame.tsx`: a file drag over the
 * active tab of an agent pane, else a review link of its active session
 * (project view only). A layout agent pane whose active tab has a session is
 * `reviewable` in the project view, as its web header's review button is.
 */
export function collectGridPanes(args: CollectGridPanesArgs): GridPaneInput[] {
  const groups = new Map<string, TerminalSurfaceDescriptor[]>();
  for (const surface of args.surfaces) {
    const key = surface.cellId ?? surface.key;
    const group = groups.get(key);
    if (group) group.push(surface);
    else groups.set(key, [surface]);
  }
  const out: GridPaneInput[] = [];
  for (const [id, group] of groups) {
    const cellId = group[0].cellId;
    const layout = cellId ? args.panes[cellId] : undefined;
    const kind = (layout?.kind ?? group[0].kind) as AgentKind | "empty";
    if (kind === "empty") continue;
    const shown = group.find((surface) => surface.visible && surface.rect !== null);
    const rect: LayoutRect | null = shown?.rect
      ? { x: shown.rect.x, y: shown.rect.y, w: shown.rect.w, h: shown.rect.h }
      : (args.lastRects.get(id) ?? null);
    const sources: readonly GridTabSource[] = layout
      ? layout.tabs
      : group.map((surface) => ({
          id: surface.tabId ?? surface.key,
          sessionId: surface.sessionId,
        }));
    if (sources.length === 0) continue;
    // The spotlight shows one session per frame: that tab is the active one
    // there, whatever the pane's own active tab is.
    const activeTabId =
      args.crossProject && shown
        ? (shown.tabId ?? shown.key)
        : (layout?.activeTabId ?? sources[0].id);
    const interactive = !args.crossProject && layout !== undefined;
    const tabs = sources.map((tab): GridTab => {
      const sessionId = tab.sessionId ?? null;
      const status = sessionId
        ? args.sessionStatus(sessionId)
        : { state: "idle" as const, unread: false };
      const label = !layout && sessionId ? args.orphanLabel(sessionId, kind) : args.tabLabel(tab);
      const out: GridTab = {
        id: tab.id,
        sessionId,
        label,
        state: status.state,
        unread: status.unread,
        nativeBody:
          args.nativeBodies &&
          kind !== "shell" &&
          sessionId !== null &&
          args.parked?.(sessionId) !== true,
        renamable: interactive,
      };
      const tooltip = tabTooltip(label, sessionId ? args.lastPrompt?.(sessionId) : undefined);
      if (tooltip) out.tooltip = tooltip;
      return out;
    });
    const activeSession = tabs.find((tab) => tab.id === activeTabId)?.sessionId ?? null;
    const highlight: GridHighlight | null =
      kind !== "shell" && args.fileDropTarget === activeTabId
        ? "file-drop"
        : !args.crossProject && activeSession !== null && args.reviewLinked?.(activeSession)
          ? "review-link"
          : null;
    out.push({
      id,
      rect,
      kind,
      visible: shown !== undefined,
      activeTabId,
      tabs,
      draggable: interactive,
      highlight,
      reviewable: interactive && kind !== "shell" && activeSession !== null,
    });
  }
  return out;
}

// ---- dividers -------------------------------------------------------------------

/** Width of the web divider hit area (`divider-layer.tsx`), CSS pixels. */
export const DIVIDER_HIT_PX = 6;

/** What the store needs to move one divider — the same inputs the web divider
 *  hands `setSplitRatiosByBoundary`. */
export interface GridDividerBinding {
  axis: Axis;
  leftLeafIds: string[];
  rightLeafIds: string[];
  visibleLeafIds: string[];
  /** Along-axis start / end (0..1 of the grid) of the two siblings it sits
   *  between. A reset puts the boundary at their midpoint. */
  pairStart: number;
  pairEnd: number;
}

export function dividerKey(path: readonly number[], index: number): string {
  return `${path.join(".")}/${index}`;
}

/**
 * Dividers of the (pruned, possibly drag-preview) tree the grid renders, in
 * layout units, plus the binding each one needs to move. Same walk as
 * `divider-layer.tsx`; ids follow the leaves on each side, so a boundary keeps
 * its id while the tree reshapes around it.
 */
export function gridDividers(
  tree: LayoutNode | null,
  bounds: GridBounds,
  hitPx: number = DIVIDER_HIT_PX,
): { dividers: GridDivider[]; bindings: Map<string, GridDividerBinding> } {
  const dividers: GridDivider[] = [];
  const bindings = new Map<string, GridDividerBinding>();
  if (!tree) return { dividers, bindings };
  const visibleLeafIds = leafIds(tree);
  const halfX = bounds.width > 0 ? ((hitPx / 2) * LAYOUT_UNIT) / bounds.width : 30;
  const halfY = bounds.height > 0 ? ((hitPx / 2) * LAYOUT_UNIT) / bounds.height : 30;

  const walk = (node: LayoutNode, rect: LayoutRect, path: number[]): void => {
    if (node.kind === "leaf") return;
    const row = node.axis === "row";
    const childLeaves = node.children.map((child) => leafIds(child));
    const childRects: LayoutRect[] = [];
    let offset = 0;
    for (let i = 0; i < node.children.length; i++) {
      const share = node.ratios[i] ?? 0;
      if (row) {
        const w = rect.w * share;
        childRects.push({ x: rect.x + offset, y: rect.y, w, h: rect.h });
        offset += w;
      } else {
        const h = rect.h * share;
        childRects.push({ x: rect.x, y: rect.y + offset, w: rect.w, h });
        offset += h;
      }
    }
    for (let i = 0; i < node.children.length - 1; i++) {
      const before = childRects[i];
      const after = childRects[i + 1];
      const at = row ? before.x + before.w : before.y + before.h;
      dividers.push({
        id: `${node.axis}:${childLeaves[i].join(",")}|${childLeaves[i + 1].join(",")}`,
        orientation: row ? "vertical" : "horizontal",
        rect: row
          ? { x: at - halfX, y: rect.y, w: halfX * 2, h: rect.h }
          : { x: rect.x, y: at - halfY, w: rect.w, h: halfY * 2 },
        path: [...path],
        index: i,
      });
      bindings.set(dividerKey(path, i), {
        axis: node.axis,
        leftLeafIds: childLeaves[i],
        rightLeafIds: childLeaves[i + 1],
        visibleLeafIds,
        pairStart: (row ? before.x : before.y) / LAYOUT_UNIT,
        pairEnd: (row ? after.x + after.w : after.y + after.h) / LAYOUT_UNIT,
      });
    }
    node.children.forEach((child, i) => walk(child, childRects[i], [...path, i]));
  };
  walk(tree, FULL_RECT, []);
  return { dividers, bindings };
}

// ---- motion ---------------------------------------------------------------------

const NAMED_EASINGS: Record<string, CubicBezier> = {
  linear: [0, 0, 1, 1],
  ease: [0.25, 0.1, 0.25, 1],
  "ease-in": [0.42, 0, 1, 1],
  "ease-out": [0, 0, 0.58, 1],
  "ease-in-out": [0.42, 0, 0.58, 1],
};

/** `[x1, y1, x2, y2]` of a CSS timing function, or null when it is not a
 *  cubic bezier (steps, linear() with stops, garbage). */
export function parseCubicBezier(value: string | undefined | null): CubicBezier | null {
  const v = value?.trim().toLowerCase();
  if (!v) return null;
  if (v in NAMED_EASINGS) return NAMED_EASINGS[v];
  const match = /^cubic-bezier\(([^)]+)\)$/.exec(v);
  const parts = match?.[1].split(",").map((part) => Number.parseFloat(part));
  if (parts?.length === 4 && parts.every((n) => Number.isFinite(n))) {
    return parts as CubicBezier;
  }
  return null;
}

/** Split a CSS list on top-level commas (not the ones inside parentheses). */
export function splitCssList(value: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < value.length; i++) {
    const ch = value[i];
    if (ch === "(") depth++;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    else if (ch === "," && depth === 0) {
      out.push(value.slice(start, i).trim());
      start = i + 1;
    }
  }
  out.push(value.slice(start).trim());
  return out.filter((part) => part.length > 0);
}

/** `"0.16s"` / `"160ms"` → milliseconds, NaN when unreadable. */
export function parseTimeMs(value: string): number {
  const v = value.trim().toLowerCase();
  if (v.endsWith("ms")) return Number.parseFloat(v);
  if (v.endsWith("s")) return Number.parseFloat(v) * 1000;
  return Number.NaN;
}

/**
 * The motion a computed `transition` gives `property` — how the web frames
 * move (`.leaf-frame`'s `left 160ms var(--motion-ease)`). Null when the
 * property does not transition (reduced motion reads as ~0 ms: also null).
 */
export function transitionFor(
  property: string,
  style: Pick<
    CSSStyleDeclaration,
    "transitionProperty" | "transitionDuration" | "transitionTimingFunction"
  >,
): GridAnimate | null {
  const properties = splitCssList(style.transitionProperty);
  const durations = splitCssList(style.transitionDuration);
  const easings = splitCssList(style.transitionTimingFunction);
  let index = properties.indexOf(property);
  if (index < 0) index = properties.indexOf("all");
  if (index < 0 || durations.length === 0 || easings.length === 0) return null;
  const durationMs = parseTimeMs(durations[index % durations.length]);
  const easing = parseCubicBezier(easings[index % easings.length]);
  if (!Number.isFinite(durationMs) || durationMs < 1 || !easing) return null;
  return { durationMs: Math.round(durationMs), easing };
}

/** Everything a snapshot transition can be judged by. */
export interface GridMotionKey {
  /** Visible panes, their rects and the maximized pane. */
  geometry: string;
  bounds: string;
  /** What the grid shows (project, scope, spotlight). */
  view: string;
}

/**
 * `animate` for a snapshot following `previous`: the web frames' motion when
 * the layout itself moved (split, close, minimize, restore, maximize), null
 * for the first snapshot, during a divider drag or a window resize (the grid
 * tracks those 1:1), when the canvas moved or resized, when the view switched
 * (a project switch is instant on the web too), and when nothing moved.
 */
export function decideAnimate(args: {
  previous: GridMotionKey | null;
  next: GridMotionKey;
  gesture: boolean;
  motion: GridAnimate | null;
}): GridAnimate | null {
  const { previous, next } = args;
  if (!previous || args.gesture || !args.motion) return null;
  if (previous.bounds !== next.bounds || previous.view !== next.view) return null;
  if (previous.geometry === next.geometry) return null;
  return args.motion;
}

export function motionKey(input: GridSnapshotInput, view: string): GridMotionKey {
  const shown = input.panes
    .filter((pane) => pane.visible && pane.rect !== null)
    .map((pane) => {
      const r = roundRect(pane.rect ?? FULL_RECT);
      return `${pane.id}:${r.x},${r.y},${r.w},${r.h}`;
    });
  const b = input.bounds;
  return {
    geometry: `${input.maximized ?? ""}|${shown.join(";")}`,
    bounds: `${round2(b.x)},${round2(b.y)},${round2(b.width)},${round2(b.height)}`,
    view,
  };
}

// ---- colors ---------------------------------------------------------------------

/** `[r, g, b, a]`: channels 0..255, alpha 0..1. */
export type Rgba = [number, number, number, number];

const clamp01 = (n: number): number => Math.min(1, Math.max(0, n));

function gammaEncode(linear: number): number {
  const c = clamp01(linear);
  return c <= 0.003_130_8 ? 12.92 * c : 1.055 * c ** (1 / 2.4) - 0.055;
}

function oklabToRgb(l: number, a: number, b: number): [number, number, number] {
  const l_ = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b) ** 3;
  const m_ = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b) ** 3;
  const s_ = (l - 0.089_484_177_5 * a - 1.291_485_548 * b) ** 3;
  return [
    gammaEncode(4.076_741_662_1 * l_ - 3.307_711_591_3 * m_ + 0.230_969_929_2 * s_) * 255,
    gammaEncode(-1.268_438_004_6 * l_ + 2.609_757_401_1 * m_ - 0.341_319_396_5 * s_) * 255,
    gammaEncode(-0.004_196_086_3 * l_ - 0.703_418_614_7 * m_ + 1.707_614_701 * s_) * 255,
  ];
}

/** A number token; `%` maps onto `percentOf`. `none` is 0. */
function num(token: string | undefined, percentOf = 1): number {
  if (token === undefined || token === "none") return 0;
  const n = Number.parseFloat(token);
  if (!Number.isFinite(n)) return Number.NaN;
  return token.endsWith("%") ? (n / 100) * percentOf : n;
}

function hue(token: string | undefined): number {
  if (token === undefined || token === "none") return 0;
  const n = Number.parseFloat(token);
  if (token.endsWith("rad")) return (n * 180) / Math.PI;
  if (token.endsWith("turn")) return n * 360;
  return n;
}

/**
 * Parse a computed CSS color: hex, `rgb()`/`rgba()` (comma or space syntax),
 * `color(srgb | srgb-linear | display-p3 …)`, `oklab()`, `oklch()`,
 * `transparent`. Null for anything else (`lab()`, named colors, `var()`).
 */
export function parseCssColor(value: string): Rgba | null {
  const v = value.trim().toLowerCase();
  if (!v) return null;
  if (v === "transparent") return [0, 0, 0, 0];
  if (v.startsWith("#")) {
    const hex = v.slice(1);
    if (!/^[0-9a-f]+$/.test(hex)) return null;
    const expand =
      hex.length === 3 || hex.length === 4
        ? hex
            .split("")
            .map((c) => c + c)
            .join("")
        : hex;
    if (expand.length !== 6 && expand.length !== 8) return null;
    const channel = (i: number): number => Number.parseInt(expand.slice(i, i + 2), 16);
    return [channel(0), channel(2), channel(4), expand.length === 8 ? channel(6) / 255 : 1];
  }
  const match = /^([a-z-]+)\((.*)\)$/.exec(v);
  if (!match) return null;
  const [, name, body] = match;
  const [main, alphaPart] = body.split("/");
  const parts = main.split(/[\s,]+/).filter(Boolean);
  let alpha = 1;
  if (alphaPart !== undefined) alpha = num(alphaPart.trim());
  else if ((name === "rgba" || name === "rgb") && parts.length === 4) alpha = num(parts[3]);
  let rgb: [number, number, number];
  switch (name) {
    case "rgb":
    case "rgba":
      rgb = [num(parts[0], 255), num(parts[1], 255), num(parts[2], 255)];
      break;
    case "color": {
      const [space, ...channels] = parts;
      const unit = channels.slice(0, 3).map((c) => num(c));
      if (space === "srgb-linear") {
        rgb = [gammaEncode(unit[0]) * 255, gammaEncode(unit[1]) * 255, gammaEncode(unit[2]) * 255];
      } else if (space === "srgb" || space === "display-p3" || space === "a98-rgb") {
        // Wide-gamut spaces are close enough to sRGB for chrome tints.
        rgb = [unit[0] * 255, unit[1] * 255, unit[2] * 255];
      } else return null;
      break;
    }
    case "oklab":
      rgb = oklabToRgb(num(parts[0]), num(parts[1], 0.4), num(parts[2], 0.4));
      break;
    case "oklch": {
      const chroma = num(parts[1], 0.4);
      const h = (hue(parts[2]) * Math.PI) / 180;
      rgb = oklabToRgb(num(parts[0]), chroma * Math.cos(h), chroma * Math.sin(h));
      break;
    }
    default:
      return null;
  }
  if (![...rgb, alpha].every((n) => Number.isFinite(n))) return null;
  return [
    Math.min(255, Math.max(0, rgb[0])),
    Math.min(255, Math.max(0, rgb[1])),
    Math.min(255, Math.max(0, rgb[2])),
    clamp01(alpha),
  ];
}

/** `top` painted over `base` (source-over). */
export function over(top: Rgba, base: Rgba): Rgba {
  const a = top[3] + base[3] * (1 - top[3]);
  if (a <= 0) return [0, 0, 0, 0];
  const channel = (i: number): number => (top[i] * top[3] + base[i] * base[3] * (1 - top[3])) / a;
  return [channel(0), channel(1), channel(2), a];
}

export function withAlpha(color: Rgba, alpha: number): Rgba {
  return [color[0], color[1], color[2], color[3] * alpha];
}

/** `#rrggbb` of an (assumed opaque) color. */
export function toHex(color: Rgba): string {
  const hex = (n: number): string =>
    Math.round(Math.min(255, Math.max(0, n)))
      .toString(16)
      .padStart(2, "0");
  return `#${hex(color[0])}${hex(color[1])}${hex(color[2])}`;
}

// ---- terminal appearance --------------------------------------------------------

const PALETTE_KEYS = [
  "black",
  "red",
  "green",
  "yellow",
  "blue",
  "magenta",
  "cyan",
  "white",
  "brightBlack",
  "brightRed",
  "brightGreen",
  "brightYellow",
  "brightBlue",
  "brightMagenta",
  "brightCyan",
  "brightWhite",
] as const;

const HEX = /^#[0-9a-f]{6}$/i;

export interface TerminalAppearance {
  fontSize: number;
  background?: string;
  foreground?: string;
  cursor?: string;
  /** All 16 ANSI colors, or absent when any slot is not a plain hex color. */
  palette?: string[];
}

/** Font size and theme colors in the shape the native terminals take
 *  (`theme.terminal` of the snapshot). */
export function currentTerminalAppearance(): TerminalAppearance {
  const theme = (getCurrentXtermTheme() ?? {}) as Record<string, string | undefined>;
  const color = (value: string | undefined): string | undefined =>
    value && HEX.test(value) ? value : undefined;
  const palette = PALETTE_KEYS.map((key) => color(theme[key]));
  const out: TerminalAppearance = { fontSize: terminalFontSize() };
  const background = color(theme.background);
  const foreground = color(theme.foreground);
  const cursor = color(theme.cursor);
  if (background) out.background = background;
  if (foreground) out.foreground = foreground;
  if (cursor) out.cursor = cursor;
  // Positional: only usable when every one of the 16 slots is a hex color.
  if (palette.every((c) => c !== undefined)) out.palette = palette as string[];
  return out;
}

// ---- reading the theme ----------------------------------------------------------

/** raum-default-dark, for when the CSS cannot be read. */
export const FALLBACK_THEME: GridTheme = {
  canvas: "#3b3b3e",
  pane: "#141418",
  paneSheen: "#1d1d21",
  border: "#2c2c2f",
  borderFocused: "#5f5f62",
  header: "#1f1f23",
  headerBorder: "#323236",
  headerText: "#fafafa",
  headerTextMuted: "#aeaeb0",
  headerFocused: "#fafafa",
  headerTextFocused: "#141418",
  headerTextMutedFocused: "#6e6e71",
  tabTextFocused: "#4f4f52",
  tabActive: "#444447",
  tabHover: "#3c3c3f",
  tabIdle: "#2e2e32",
  tabActiveFocused: "#cbcbcc",
  tabHoverFocused: "#d9d9d9",
  tabIdleFocused: "#e6e6e7",
  accent: "#38bdf8",
  projectAccent: "#7dd3fc",
  dividerIdle: "#6d6d6f",
  danger: "#ff6467",
  stateWorking: "#38bdf8",
  stateWaiting: "#eab308",
  stateCompleted: "#22c55e",
  stateErrored: "#ff6467",
  radius: 12,
  headerHeight: 33,
  headerDimOpacity: 0.62,
  chromeFontFamily: "JetBrains Mono",
  chromeFontSize: 10,
  terminal: { fontSize: 13 },
};

const BLACK: Rgba = [0, 0, 0, 1];

function px(value: string, fallback: number): number {
  const n = Number.parseFloat(value);
  return Number.isFinite(n) ? n : fallback;
}

/** Header height as the web lays it out — the frame's top border plus the
 *  header strip (`h-8`) — or null while no web header is mounted. The web
 *  header is hidden with `visibility`, so it still has a box. */
function measureHeaderHeight(root: HTMLElement): number | null {
  const handle = root.querySelector<HTMLElement>(".terminal-chrome-frame .pane-drag-handle");
  const height = handle?.getBoundingClientRect().height ?? 0;
  if (!handle || height <= 0) return null;
  const frame = handle.closest<HTMLElement>(".leaf-frame");
  return height + px(frame ? getComputedStyle(frame).borderTopWidth : "1", 1);
}

/** `--pane-gap` in CSS pixels. */
function readGap(root: HTMLElement): number {
  return px(getComputedStyle(root).getPropertyValue("--pane-gap"), 6);
}

/** Resolves CSS custom properties to colors, `color-mix()` included, by
 *  letting the engine compute them on a probe element. */
function colorReader(): { read: (token: string) => Rgba | null; done: () => void } {
  const probe = document.createElement("span");
  probe.setAttribute("aria-hidden", "true");
  probe.style.cssText = "position:absolute;visibility:hidden;pointer-events:none;width:0;height:0";
  document.body.appendChild(probe);
  let canvas: CanvasRenderingContext2D | null | undefined;
  const viaCanvas = (computed: string): Rgba | null => {
    // Last resort for color spaces the parser does not know (lab, lch, …):
    // let a 2D canvas rasterize it.
    if (canvas === undefined) {
      try {
        const el = document.createElement("canvas");
        el.width = 1;
        el.height = 1;
        canvas = el.getContext("2d", { willReadFrequently: true });
      } catch {
        canvas = null;
      }
    }
    if (!canvas) return null;
    canvas.clearRect(0, 0, 1, 1);
    canvas.fillStyle = "#000";
    canvas.fillStyle = computed;
    canvas.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = canvas.getImageData(0, 0, 1, 1).data;
    return a === 0 ? [0, 0, 0, 0] : [r, g, b, a / 255];
  };
  return {
    read: (token) => {
      probe.style.color = "";
      probe.style.color = token.startsWith("--") ? `var(${token})` : token;
      const computed = getComputedStyle(probe).color;
      if (!computed) return null;
      return parseCssColor(computed) ?? viaCanvas(computed);
    },
    done: () => probe.remove(),
  };
}

/**
 * The theme tokens of contract 1, read from the live CSS: the same custom
 * properties the web chrome is painted with (`styles.css`: `[data-dnd-root]`,
 * `.leaf-frame`, `.pane-drag-handle`, the `.pane-selected` header inversion,
 * TabItem's chips, `.pane-divider`). Translucent tokens are composited over
 * what they sit on, so every color goes out opaque.
 */
export function readGridTheme(root: HTMLElement): GridTheme {
  const reader = colorReader();
  try {
    const rootStyle = getComputedStyle(root);
    const pick = (token: string, fallback: string): Rgba =>
      reader.read(token) ?? parseCssColor(fallback) ?? BLACK;
    const solid = (color: Rgba, base: Rgba): Rgba => over(color, over(base, BLACK));

    const background = solid(pick("--background", "#141418"), BLACK);
    const foreground = solid(pick("--foreground", "#fafafa"), background);
    const selected = pick("--selected", "rgb(250 250 250 / 0.16)");
    const hover = pick("--hover", "rgb(250 250 250 / 0.06)");
    const active = pick("--active", "rgb(250 250 250 / 0.12)");
    // The canvas is the root's `--selected` over the wrapper's `--background`.
    const rootBg = parseCssColor(rootStyle.backgroundColor) ?? selected;
    const canvas = solid(rootBg, background);
    const pane = solid(pick("--terminal-bg", "#141418"), background);
    const border = solid(pick("--border", "rgb(255 255 255 / 0.1)"), pane);
    const header = solid(pick("--surface-raised", "#1f1f23"), pane);
    const headerFocused = foreground;
    const accentChannels = rootStyle
      .getPropertyValue("--accent-split")
      .trim()
      .split(/[\s,]+/)
      .map((n) => Number.parseFloat(n));
    const accent: Rgba =
      accentChannels.length === 3 && accentChannels.every((n) => Number.isFinite(n))
        ? [accentChannels[0], accentChannels[1], accentChannels[2], 1]
        : [56, 189, 248, 1];
    const onHeader = (token: string, fallback: string): string =>
      toHex(solid(pick(token, fallback), header));

    const headerHeight = measureHeaderHeight(root) ?? FALLBACK_THEME.headerHeight;
    const tab = root.querySelector<HTMLElement>(".pane-header-tab");
    const chromeFontSize = tab
      ? px(getComputedStyle(tab).fontSize, FALLBACK_THEME.chromeFontSize)
      : FALLBACK_THEME.chromeFontSize;
    const family = getComputedStyle(document.body).fontFamily.split(",")[0]?.trim() ?? "";

    return {
      canvas: toHex(canvas),
      pane: toHex(pane),
      // `.leaf-frame` fill: `color-mix(in oklab, --terminal-bg 96%, --foreground)` → `--terminal-bg`.
      paneSheen: toHex(over(withAlpha(foreground, 0.04), pane)),
      border: toHex(border),
      borderFocused: toHex(over(withAlpha(foreground, 0.26), border)),
      header: toHex(header),
      headerBorder: onHeader("--border-subtle", "rgb(250 250 250 / 0.08)"),
      headerText: toHex(solid(foreground, header)),
      headerTextMuted: onHeader("--foreground-subtle", "rgb(250 250 250 / 0.65)"),
      headerFocused: toHex(headerFocused),
      headerTextFocused: toHex(background),
      // `color-mix(in oklab, var(--background) 58% | 72%, var(--foreground))`.
      headerTextMutedFocused: toHex(over(withAlpha(background, 0.58), headerFocused)),
      tabTextFocused: toHex(over(withAlpha(background, 0.72), headerFocused)),
      tabActive: toHex(over(selected, header)),
      tabHover: toHex(over(active, header)),
      tabIdle: toHex(over(hover, header)),
      tabActiveFocused: toHex(over(withAlpha(background, 0.2), headerFocused)),
      tabHoverFocused: toHex(over(withAlpha(background, 0.14), headerFocused)),
      tabIdleFocused: toHex(over(withAlpha(background, 0.08), headerFocused)),
      accent: toHex(accent),
      projectAccent: toHex(
        parseCssColor(rootStyle.getPropertyValue("--project-accent").trim()) ??
          parseCssColor(rootStyle.getPropertyValue("--foreground").trim()) ??
          accent,
      ),
      dividerIdle: toHex(over([255, 255, 255, 0.22], canvas)),
      danger: onHeader("--destructive", "#ff6467"),
      stateWorking: onHeader("--info", "#38bdf8"),
      stateWaiting: onHeader("--warning", "#eab308"),
      stateCompleted: onHeader("--success", "#22c55e"),
      stateErrored: onHeader("--destructive", "#ff6467"),
      radius: px(rootStyle.getPropertyValue("--pane-radius"), FALLBACK_THEME.radius),
      headerHeight: Math.round(headerHeight * 100) / 100,
      headerDimOpacity: FALLBACK_THEME.headerDimOpacity,
      chromeFontFamily: family.replace(/^["']|["']$/g, "") || FALLBACK_THEME.chromeFontFamily,
      chromeFontSize,
      terminal: currentTerminalAppearance(),
    };
  } catch {
    return { ...FALLBACK_THEME, terminal: currentTerminalAppearance() };
  } finally {
    reader.done();
  }
}

/** The grid canvas: the root's padding box (its border is the outer gutter). */
function readBounds(root: HTMLElement): GridBounds {
  const r = root.getBoundingClientRect();
  const style = getComputedStyle(root);
  const edge = (value: string): number => Number.parseFloat(value) || 0;
  const left = edge(style.borderLeftWidth);
  const top = edge(style.borderTopWidth);
  return {
    x: r.left + left,
    y: r.top + top,
    width: Math.max(0, r.width - left - edge(style.borderRightWidth)),
    height: Math.max(0, r.height - top - edge(style.borderBottomWidth)),
  };
}

function sameBounds(a: GridBounds, b: GridBounds): boolean {
  return (
    Math.abs(a.x - b.x) < 0.25 &&
    Math.abs(a.y - b.y) < 0.25 &&
    Math.abs(a.width - b.width) < 0.25 &&
    Math.abs(a.height - b.height) < 0.25
  );
}

/** The web frames' layout motion, read off a mounted `.leaf-frame`. */
function readMotion(root: HTMLElement): GridAnimate | null {
  const frame = root.querySelector<HTMLElement>(".terminal-chrome-frame");
  if (frame) return transitionFor("left", getComputedStyle(frame));
  const easing = parseCubicBezier(getComputedStyle(root).getPropertyValue("--motion-ease"));
  return easing ? { durationMs: 160, easing } : null;
}

// ---- keys -----------------------------------------------------------------------

export interface NativeKeyEvent {
  key?: string;
  code?: string;
  meta?: boolean;
  shift?: boolean;
  alt?: boolean;
  ctrl?: boolean;
}

/** Replay a shortcut the native grid handed back (a `key` event) as a
 *  `keydown` on `window`, where the keymap listens. */
export function replayNativeKey(event: NativeKeyEvent): void {
  window.dispatchEvent(
    new KeyboardEvent("keydown", {
      key: event.key ?? "",
      code: event.code ?? "",
      metaKey: event.meta === true,
      shiftKey: event.shift === true,
      altKey: event.alt === true,
      ctrlKey: event.ctrl === true,
      bubbles: true,
      cancelable: true,
    }),
  );
}

// ---- overlays -------------------------------------------------------------------

/** Sample spacing for the overlay scan, in CSS pixels. */
export const SCAN_STEP = 40;
/** Fastest the scan may repeat when something keeps changing. */
export const SCAN_MIN_INTERVAL_MS = 50;
/** Heartbeat for changes no observer reports (pure `:hover` styling). */
export const SCAN_IDLE_INTERVAL_MS = 500;

const REPLACED = new Set([
  "IMG",
  "SVG",
  "CANVAS",
  "VIDEO",
  "IFRAME",
  "INPUT",
  "TEXTAREA",
  "SELECT",
]);

/** `[r, g, b, a]` (0–1) of a computed CSS color, or null when unreadable. */
function paintColor(value: string): [number, number, number, number] | null {
  const numbers = value.match(/-?\d*\.?\d+(?:e-?\d+)?%?/gi);
  if (!numbers || numbers.length < 3) return null;
  const n = numbers.map((token) =>
    token.endsWith("%") ? Number.parseFloat(token) / 100 : Number.parseFloat(token),
  );
  if (value.startsWith("rgb")) return [n[0] / 255, n[1] / 255, n[2] / 255, n[3] ?? 1];
  if (value.startsWith("color(")) return [n[0], n[1], n[2], n[3] ?? 1];
  // Other spaces (oklab, lab, …): the hue is not worth converting here, and a
  // backdrop is near-black in practice — keep its opacity, which is what shows.
  return [0, 0, 0, n[3] ?? 1];
}

interface Paint {
  /** Opaque enough to hide what is under it. */
  opaque: boolean;
  /** Flat translucent color, when that is all the element paints. */
  tint: [number, number, number, number] | null;
}

/** What this element itself puts on screen (not its children), or null. */
function paintOf(el: Element, style: CSSStyleDeclaration): Paint | null {
  if (REPLACED.has(el.tagName.toUpperCase())) return { opaque: true, tint: null };
  if (style.backgroundImage !== "none") return { opaque: true, tint: null };
  const bg = style.backgroundColor;
  if (bg === "transparent") return null;
  const color = paintColor(bg);
  if (!color) return { opaque: true, tint: null };
  if (color[3] <= 0.01) return null;
  return color[3] >= 0.9 ? { opaque: true, tint: null } : { opaque: false, tint: color };
}

function hasOwnText(el: Element): boolean {
  for (const node of el.childNodes) {
    if (node.nodeType === Node.TEXT_NODE && node.textContent?.trim()) return true;
  }
  return false;
}

export interface Overlays {
  /** `[x, y, w, h, ...]` — opaque web elements over the grid: cut out. */
  holes: number[];
  /** `[x, y, w, h, r, g, b, a, ...]` — translucent ones: tinted natively. */
  veils: number[];
}

/** The area to scan, in viewport CSS pixels. */
export interface ScanArea {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/**
 * Web elements drawn over the native grid (a view layered above the webview)
 * — menus, dialogs and their backdrops, tooltips, in-pane overlays — relative
 * to `area`'s top-left, so the grid cuts them out or tints them and they stay
 * visible.
 *
 * Found by hit-testing a grid of points across the whole grid once. Being hit
 * is not enough: the grid root holds raum's own structure — surface frames
 * with transparent bodies, the hidden chrome layer, each web terminal — and
 * none of that may hide the native grid. A point counts as covered only when
 * the element there, or an ancestor short of that structure, actually paints:
 *
 *   - inside a pane body the structure ends at the body's web terminal
 *     (`.xterm`): the terminal itself, and every wrapper around it, is content
 *     (a shell pane's body shows through the grid's transparent body), while
 *     a find bar or banner next to it is an overlay;
 *   - anywhere else inside the grid root it ends at the root;
 *   - outside the root (portaled menus, dialogs, toasts) it ends at the first
 *     ancestor that contains the root.
 *
 * The outermost opaque box on that chain becomes a cut-out (exact edges for
 * menus and dialogs); a chain that only paints a translucent color, like a
 * dialog's dim backdrop, becomes a veil so the terminal stays visible under it.
 */
export function findGridOverlays(root: HTMLElement, area: ScanArea): Overlays {
  const result: Overlays = { holes: [], veils: [] };
  if (area.right - area.left <= 0 || area.bottom - area.top <= 0) return result;
  const styles = new Map<Element, CSSStyleDeclaration>();
  const styleOf = (e: Element): CSSStyleDeclaration => {
    let style = styles.get(e);
    if (!style) {
      style = getComputedStyle(e);
      styles.set(e, style);
    }
    return style;
  };
  /** Where the hit element's own structure ends (see above). */
  const baseOf = (hit: Element): Element => {
    if (!root.contains(hit)) return root;
    const body = hit.closest(".terminal-surface-body");
    if (body && root.contains(body)) {
      return body.querySelector(".xterm") ?? body.firstElementChild ?? body;
    }
    return root;
  };
  interface Verdict {
    solid: Element | null;
    veil: { el: Element; color: [number, number, number, number] } | null;
  }
  const verdicts = new Map<Element, Verdict>();
  const solids = new Set<Element>();
  const veils = new Map<Element, [number, number, number, number]>();

  const probe = (x: number, y: number): void => {
    const hit = document.elementFromPoint(x, y);
    if (!hit) return;
    let verdict = verdicts.get(hit);
    if (!verdict) {
      verdict = { solid: null, veil: null };
      const base = baseOf(hit);
      if (hit !== base && !hit.contains(base) && !base.contains(hit)) {
        let opacity = 1;
        for (let e: Element | null = hit; e && !e.contains(base); e = e.parentElement) {
          const style = styleOf(e);
          opacity *= Number(style.opacity) || 0;
          // A `visibility: hidden` element paints nothing itself, but a child
          // can still show (the tab menu inside the hidden web header). The
          // hit itself is always visible: hit testing skips hidden elements.
          if (style.visibility !== "visible") continue;
          const paint = paintOf(e, style);
          if (paint?.opaque || (e === hit && hasOwnText(e))) verdict.solid = e;
          else if (paint?.tint) verdict.veil = { el: e, color: paint.tint };
        }
        if (opacity < 0.05) verdict = { solid: null, veil: null };
        // A translucent layer above an opaque one hides nothing extra.
        if (verdict.solid) verdict.veil = null;
      }
      verdicts.set(hit, verdict);
    }
    if (verdict.solid) solids.add(verdict.solid);
    if (verdict.veil) veils.set(verdict.veil.el, verdict.veil.color);
  };

  const xs: number[] = [];
  const ys: number[] = [];
  for (let x = area.left + 2; x < area.right - 1; x += SCAN_STEP) xs.push(x);
  for (let y = area.top + 2; y < area.bottom - 1; y += SCAN_STEP) ys.push(y);
  xs.push(area.right - 2);
  ys.push(area.bottom - 2);
  for (const y of ys) for (const x of xs) probe(x, y);

  const clip = (el: Element): [number, number, number, number] | null => {
    const r = el.getBoundingClientRect();
    const left = Math.max(r.left, area.left);
    const top = Math.max(r.top, area.top);
    const right = Math.min(r.right, area.right);
    const bottom = Math.min(r.bottom, area.bottom);
    if (right - left < 1 || bottom - top < 1) return null;
    return [
      Math.floor(left - area.left),
      Math.floor(top - area.top),
      Math.ceil(right - left) + 1,
      Math.ceil(bottom - top) + 1,
    ];
  };
  for (const el of solids) {
    const rect = clip(el);
    if (rect) result.holes.push(...rect);
  }
  for (const [el, color] of veils) {
    const rect = clip(el);
    if (rect) result.veils.push(...rect, ...color);
  }
  return result;
}

// ---- availability and state shared with the surfaces ----------------------------

const OPT_OUT_KEY = "raum:native-term";

function optedOut(): boolean {
  try {
    return localStorage.getItem(OPT_OUT_KEY) === "0";
  } catch {
    return false;
  }
}

const [available, setAvailable] = createSignal(false);
let availabilityAsked = false;

function askAvailability(): void {
  if (availabilityAsked || optedOut()) return;
  availabilityAsked = true;
  void Promise.resolve()
    .then(() => invoke<boolean>("native_grid_available"))
    .then((ok) => {
      if (ok !== true) return;
      listenForEvents();
      setAvailable(true);
    })
    .catch(() => {});
}

/** True once the backend reported the grid (and the user did not opt out). */
export const nativeGridAvailable: Accessor<boolean> = available;

const [gridActive, setGridActive] = createSignal(false);

/** True while the native grid draws the panes (it has applied a snapshot). */
export const nativeGridActive: Accessor<boolean> = gridActive;

const sameSet = (a: ReadonlySet<string>, b: ReadonlySet<string>): boolean =>
  a.size === b.size && [...a].every((id) => b.has(id));

/** Sessions the latest applied snapshot draws natively. Their web terminal
 *  receives no output, so its stale pixels must not show. */
const [nativeSessions, setNativeSessions] = createSignal<ReadonlySet<string>>(new Set(), {
  equals: sameSet,
});

/** Whether the native grid draws `sessionId` right now — true only once the
 *  backend has routed the session's output to it. */
export function isNativeBodySession(sessionId: string | null | undefined): boolean {
  return !!sessionId && nativeSessions().has(sessionId);
}

/** Sessions whose pane is parked (`surfaces.tsx`): their tabs go out with
 *  `nativeBody: false`, so the grid destroys their terminals and the backend
 *  stops routing their output to it. */
const [parkedSessions, setParkedSessions] = createSignal<ReadonlySet<string>>(new Set(), {
  equals: sameSet,
});

/** Mark `sessionId` parked (its web terminal was dropped) or shown again. */
export function setSessionParked(sessionId: string, parked: boolean): void {
  const current = untrack(parkedSessions);
  if (current.has(sessionId) === parked) return;
  const next = new Set(current);
  if (parked) next.add(sessionId);
  else next.delete(sessionId);
  setParkedSessions(next);
}

// ---- events (contract 3) --------------------------------------------------------

type GridEvent =
  | { type: "focus" | "tab-select" | "tab-close"; pane: string; tab: string }
  | {
      type: "tab-new" | "pane-minimize" | "pane-maximize-toggle" | "pane-close";
      pane: string;
    }
  | { type: "divider-move"; path: number[]; index: number; position: number }
  | { type: "divider-reset"; path: number[]; index: number }
  | ({ type: "key" } & NativeKeyEvent)
  | { type: "context-menu"; pane: string; tab: string; x: number; y: number }
  // Contracts 4 and 5. Fields are checked before use: they come from native
  // code.
  | ({ type: "pane-drop" } & PaneDropEvent)
  | { type: "tab-move"; tab?: unknown; fromPane?: unknown; toPane?: unknown; toIndex?: unknown }
  | ({ type: "tab-detach" } & TabDetachEvent)
  | { type: "tab-rename"; pane?: unknown; tab?: unknown; label?: unknown }
  | ({ type: "drag-hover" } & DragHoverEvent)
  | { type: "drag-end"; committed?: unknown }
  | { type: "pane-review"; pane?: unknown; tab?: unknown }
  | { type: "drag-active"; active?: unknown; kind?: unknown; source?: unknown; tab?: unknown };

export interface PaneDropEvent {
  source?: unknown;
  target?: unknown;
  zone?: unknown;
}

export interface TabDetachEvent {
  tab?: unknown;
  fromPane?: unknown;
  target?: unknown;
  zone?: unknown;
}

/** Contract 5: the native drag settled on a zone (`zone` null: on none). */
export interface DragHoverEvent {
  kind?: unknown;
  source?: unknown;
  tab?: unknown;
  target?: unknown;
  zone?: unknown;
}

/** A divider event's split path; events come from native code, so check. */
function pathOf(event: { path?: unknown }): number[] {
  return Array.isArray(event.path) ? event.path.filter((n) => typeof n === "number") : [];
}

/** A pane or tab id from an event, or null. */
function idOf(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}

/** The drop zones (contracts 4 and 5): an edge of the pane, or of the grid
 *  for a null target. There is no center zone. */
export type GridDropZone = Direction;

const DROP_ZONES: ReadonlySet<string> = new Set(["left", "right", "top", "bottom"]);

function zoneOf(value: unknown): GridDropZone | null {
  return typeof value === "string" && DROP_ZONES.has(value) ? (value as GridDropZone) : null;
}

/**
 * Finish a pane drag the way the web one does (`pane-header.tsx` `onDrop`):
 * an edge of another pane moves the pane next to it (`movePaneToEdge`), an
 * edge of the grid wraps the layout with it (`movePaneToRootEdge`). Both
 * record undo history. A drop on the pane itself changes nothing.
 */
export function dropPane(source: string, target: string | null, zone: GridDropZone): void {
  if (target === source || !runtimeLayoutStore.panes[source]) return;
  if (target === null) movePaneToRootEdge(source, zone);
  else movePaneToEdge(source, target, zone);
}

/**
 * A tab dragged out of its strip onto a pane body or a grid edge becomes a
 * pane of its own at that zone: it leaves its pane (`removeCellTab`, which
 * keeps the session; the pane's active tab falls back to a neighbour) and a
 * new pane holding the same tab splits off there (`splitPane`). That is
 * exactly the tree the drag previewed (`paneDnD.ts` `previewLayout`). Like
 * the web header's detach it records no undo history (undoing would drop the
 * new pane from the tree while its session runs on).
 *
 * A single-tab pane has nothing to detach and drops as a whole, as on the web.
 * Refused when the target pane is not in the layout tree.
 */
export function detachTab(
  tabId: string,
  fromPane: string,
  target: string | null,
  zone: GridDropZone,
): void {
  const pane = runtimeLayoutStore.panes[fromPane];
  const tab = pane?.tabs.find((t) => t.id === tabId);
  if (!pane || !tab) return;
  if (pane.tabs.length === 1) {
    dropPane(fromPane, target, zone);
    return;
  }
  if (target !== null && !runtimeLayoutStore.cells.some((cell) => cell.id === target)) return;
  const moved = unwrap(tab) as CellTab;
  const detached: PaneContent = {
    id: nextCellId(),
    kind: pane.kind,
    tabs: [moved],
    activeTabId: moved.id,
  };
  const projectSlug = moved.projectSlug ?? pane.projectSlug;
  const worktreeId = moved.worktreeId ?? pane.worktreeId;
  if (projectSlug !== undefined) detached.projectSlug = projectSlug;
  if (worktreeId !== undefined) detached.worktreeId = worktreeId;
  batch(() => {
    removeCellTab(fromPane, tabId);
    splitPane(detached, target, zone);
  });
}

/**
 * Move a tab into another pane's strip at `toIndex`. The web has no such
 * gesture and the store no such operation, so this composes it: the same tab
 * object (so its terminal surface stays mounted) is added to the target pane
 * with `upsertCell` — which replaces the content of a pane already in the tree
 * and leaves the tree alone — and removed from its pane with `removeCellTab`,
 * which closes that pane when it was the last tab (without killing the
 * session). The tab becomes the target's active tab and the target takes
 * focus. Like `detachCellTab` it records no undo history: the history holds
 * the tree, not the tabs.
 *
 * Refused (returns false, nothing changes) when the panes' kinds differ (a
 * pane's tabs share its kind), when the tab has no session yet (the spawn in
 * flight would land on a tab that moved), or when the target pane is not in
 * the layout tree.
 */
export function moveTabToPane(
  tabId: string,
  fromPane: string,
  toPane: string,
  toIndex: number,
): boolean {
  const from = runtimeLayoutStore.panes[fromPane];
  const to = runtimeLayoutStore.panes[toPane];
  const tab = from?.tabs.find((t) => t.id === tabId);
  if (!from || !to || fromPane === toPane || !tab?.sessionId || from.kind !== to.kind) {
    return false;
  }
  if (!runtimeLayoutStore.cells.some((cell) => cell.id === toPane)) return false;
  const moved: CellTab = { ...(unwrap(tab) as CellTab) };
  // The tab keeps running where it ran: without a binding of its own it
  // would otherwise inherit the new pane's project and worktree.
  if (moved.projectSlug === undefined && from.projectSlug !== undefined) {
    moved.projectSlug = from.projectSlug;
  }
  if (moved.worktreeId === undefined && from.worktreeId !== undefined) {
    moved.worktreeId = from.worktreeId;
  }
  const target = unwrap(to) as PaneContent;
  const tabs = target.tabs.slice();
  const index = Number.isFinite(toIndex) ? Math.trunc(toIndex) : tabs.length;
  tabs.splice(Math.max(0, Math.min(index, tabs.length)), 0, moved);
  batch(() => {
    upsertCell({ ...target, tabs, activeTabId: moved.id, x: 0, y: 0, w: 0, h: 0 });
    removeCellTab(fromPane, tabId);
  });
  focusFromGrid(toPane, moved.id);
  return true;
}

/** A tab dropped in a tab strip: its own (`moveCellTab`, as in the web
 *  header) or another pane's (`moveTabToPane`). */
export function moveTab(tabId: string, fromPane: string, toPane: string, toIndex: number): void {
  if (fromPane === toPane) {
    if (Number.isFinite(toIndex)) moveCellTab(fromPane, tabId, Math.trunc(toIndex));
    return;
  }
  moveTabToPane(tabId, fromPane, toPane, toIndex);
}

// ---- drag preview and drops (contract 5) ---------------------------------------

/** The preview tree's id for the pane a detached tab would become. It is not
 *  a layout id: the pane gets a real one when the drop creates it. */
export function detachPreviewPaneId(tabId: string): string {
  return `detach:${tabId}`;
}

/**
 * The landing a `drag-hover` asks to preview, or null for none (`zone` null,
 * or an event that names no pane the layout has).
 *
 * `kind: "tab"` with a tab of a pane that has others previews a detach: the
 * tab lands as a new pane (`detachPreviewPaneId`). A tab of a one-tab pane
 * drags the whole pane, as on the web.
 */
export function dragHoverPreview(event: DragHoverEvent): DragPreview | null {
  const source = idOf(event.source);
  const zone = zoneOf(event.zone);
  const pane = source ? runtimeLayoutStore.panes[source] : undefined;
  if (!source || !pane || !zone) return null;
  const target =
    event.target === null || event.target === undefined ? ROOT_TARGET : idOf(event.target);
  if (target === null) return null;
  if (target !== ROOT_TARGET && !runtimeLayoutStore.panes[target]) return null;
  if (event.kind === "tab" && pane.tabs.length > 1) {
    const tab = idOf(event.tab);
    if (!tab || !pane.tabs.some((t) => t.id === tab)) return null;
    return {
      sourceId: detachPreviewPaneId(tab),
      targetId: target,
      zone,
      detach: { fromPaneId: source, tabId: tab },
    };
  }
  if (target === source) return null;
  return { sourceId: source, targetId: target, zone, detach: null };
}

/** How long a committed `drag-end` waits for the drop event that follows it
 *  before the preview is given up and the real layout published. */
export const DROP_WAIT_MS = 300;

export interface GridDragHandler {
  hover(event: DragHoverEvent): void;
  end(committed: boolean): void;
  paneDrop(event: PaneDropEvent): void;
  tabDetach(event: TabDetachEvent): void;
  /** Any other drop (`tab-move`): `apply` runs as the preview ends. */
  drop(apply: () => void): void;
  dispose(): void;
}

/**
 * The native grid's drag events (contracts 4 and 5) against the web's drag
 * preview (`paneDnD.ts`). `settle(true)` answers an event with a snapshot,
 * published even when nothing in it changed and with `animate` set:
 *
 *   - `drag-hover` sets the preview (or clears it for `zone` null) and is
 *     answered, so the grid never waits. A repeat of the landing already
 *     shown — the grid's keep-alive while the user holds still — only
 *     restarts the preview's watchdog: nothing recomputes and nothing is
 *     published;
 *   - `drag-end` without a commit clears the preview and is answered with the
 *     real layout;
 *   - a committed `drag-end` is answered by the drop that follows it: the
 *     preview stays until that drop applies, in the same update, so the
 *     answering snapshot goes straight from the preview to the result — the
 *     same rects, nothing moves. If no drop arrives within `DROP_WAIT_MS`, the
 *     preview ends and the real layout is the answer;
 *   - every drop is answered, whether or not it changed anything.
 */
export function createGridDragHandler(settle: (animate: boolean) => void): GridDragHandler {
  let dropWait: ReturnType<typeof setTimeout> | null = null;

  const stopWaiting = (): void => {
    if (dropWait !== null) {
      clearTimeout(dropWait);
      dropWait = null;
    }
  };

  const drop = (apply: () => void): void => {
    stopWaiting();
    batch(() => {
      clearExternalDragPreview();
      apply();
    });
    settle(true);
  };

  return {
    hover(event) {
      stopWaiting();
      const preview = dragHoverPreview(event);
      if (!preview) {
        clearExternalDragPreview();
        settle(true);
        return;
      }
      const repeat = sameDragPreview(externalDragPreview(), preview);
      setExternalDragPreview(preview);
      if (!repeat) settle(true);
    },
    end(committed) {
      stopWaiting();
      if (committed) {
        dropWait = setTimeout(() => {
          dropWait = null;
          clearExternalDragPreview();
          settle(true);
        }, DROP_WAIT_MS);
        return;
      }
      clearExternalDragPreview();
      settle(true);
    },
    paneDrop(event) {
      const source = idOf(event.source);
      const zone = zoneOf(event.zone);
      drop(() => {
        if (source && zone) dropPane(source, idOf(event.target), zone);
      });
    },
    tabDetach(event) {
      const tab = idOf(event.tab);
      const fromPane = idOf(event.fromPane);
      const zone = zoneOf(event.zone);
      drop(() => {
        if (tab && fromPane && zone) detachTab(tab, fromPane, idOf(event.target), zone);
      });
    },
    drop,
    dispose() {
      stopWaiting();
      clearExternalDragPreview();
    },
  };
}

let handleEvent: ((event: GridEvent) => void) | null = null;
let listening = false;

function listenForEvents(): void {
  if (listening) return;
  listening = true;
  void listen<GridEvent>("native-grid:event", ({ payload }) => {
    if (payload && typeof payload === "object") handleEvent?.(payload);
  }).catch(() => {
    listening = false;
  });
}

/**
 * Focus a pane the way clicking it does (`surfaces.tsx` `claimFocus`): through
 * the shared activation helper outside the spotlight, plain focus inside it
 * (or for a project-less shell), then acknowledge an unread completion.
 */
export function claimPaneFocus(target: {
  cellId: string;
  tabId?: string;
  sessionId?: string;
  projectSlug?: string;
}): void {
  const slug = target.projectSlug ?? activeProjectSlug();
  if (slug && crossProjectViewMode() === null) {
    // Scope is omitted: clicking a pane never changes the sidebar selection.
    activateView({
      projectSlug: slug,
      cellId: target.cellId,
      tabId: target.tabId,
      source: "mouse",
    });
  } else {
    if (target.tabId) setActiveTabId(target.cellId, target.tabId);
    setFocusedPaneId(target.cellId);
  }
  // Acknowledge an unread completion even when the pane was focused already
  // (the focus signal stays equal, so the acknowledger effect won't re-run).
  if (target.sessionId) {
    const state = agentStore.sessions[target.sessionId]?.state;
    if (state === "completed" || state === "errored") markAcknowledged(target.sessionId);
  }
}

// The header actions below mirror `pane-header.tsx` call for call.

function closeTab(paneId: string, tabId: string): void {
  const tab = runtimeLayoutStore.panes[paneId]?.tabs.find((t) => t.id === tabId);
  if (!tab) return;
  requestTerminalKill(tab.sessionId, "native-grid");
  removeCellTab(paneId, tabId);
}

function addTab(paneId: string): void {
  const pane = runtimeLayoutStore.panes[paneId];
  if (!pane) return;
  // New tabs land in the current sidebar-scoped worktree, like the header `+`.
  const slug = activeProjectSlug() ?? pane.projectSlug;
  const worktreeId = slug ? resolveSpawnWorktree(slug) : pane.worktreeId;
  addCellTab(paneId, { projectSlug: slug, worktreeId });
}

function minimize(paneId: string): void {
  const pane = runtimeLayoutStore.panes[paneId];
  if (!pane) return;
  const activeTab = pane.tabs.find((t) => t.id === pane.activeTabId);
  const snippet = extractSnippet(activeTab?.sessionId, pane.kind as AgentKind);
  setLastSnippet(paneId, snippet, Date.now());
  minimizePane(paneId);
}

function closePane(paneId: string): void {
  const pane = runtimeLayoutStore.panes[paneId];
  if (!pane) return;
  // Kill the live sessions before collapsing the tree so no tmux session is
  // orphaned (every live session must stay user-closable).
  for (const tab of pane.tabs) requestTerminalKill(tab.sessionId, "native-grid");
  removePane(paneId);
}

function focusFromGrid(paneId: string, tabId: string | undefined): void {
  const pane = runtimeLayoutStore.panes[paneId];
  // A spotlight orphan has no layout pane; clicking its web surface does
  // nothing either.
  if (!pane) return;
  const tab =
    pane.tabs.find((t) => t.id === tabId) ?? pane.tabs.find((t) => t.id === pane.activeTabId);
  claimPaneFocus({
    cellId: paneId,
    tabId: tab?.id,
    sessionId: tab?.sessionId,
    projectSlug: tab?.projectSlug ?? pane.projectSlug,
  });
}

/** Open the web tab menu (`tab-item.tsx`) at window CSS pixels `x, y`. The
 *  menu lives in the hidden web header; CSS keeps it visible. */
function openTabMenu(root: HTMLElement, paneId: string, tabId: string, x: number, y: number): void {
  const frame = root.querySelector(`.terminal-chrome-frame[data-cell-id="${CSS.escape(paneId)}"]`);
  const tab = frame?.querySelector(`.pane-header-tab[data-tab-id="${CSS.escape(tabId)}"]`);
  tab?.dispatchEvent(
    new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: x, clientY: y }),
  );
}

/**
 * The snapshot's `drag` for `preview` shown as `tree`: the dragged pane, and
 * for a tab detach the tab's pane plus where the pane the tab becomes sits in
 * the preview (`landing`; the tab itself stays in its pane until the drop).
 */
export function gridDrag(preview: DragPreview, tree: LayoutNode | null): GridDrag {
  if (!preview.detach) return { source: preview.sourceId };
  const rect = projectToRects(tree, LAYOUT_UNIT).find((r) => r.id === preview.sourceId);
  const drag: GridDrag = { source: preview.detach.fromPaneId };
  if (rect) drag.landing = { x: rect.x, y: rect.y, w: rect.w, h: rect.h };
  return drag;
}

// ---- the grid controller --------------------------------------------------------

export interface NativeGridOptions {
  /** The grid root (`[data-dnd-root]`). */
  root: () => HTMLElement | null;
  /** The terminal surface projection. */
  surfaces: () => readonly TerminalSurfaceDescriptor[];
  /** The tree the dividers belong to (pruned, or the drag preview). */
  tree: () => LayoutNode | null;
  /** The landing `tree` previews, or null when it is the real layout. */
  preview: () => DragPreview | null;
  /** The maximized pane, if it is in the active view. */
  maximized: () => string | null;
  crossProjectMode: () => string | null;
  /** What the grid shows (project + worktree scope); a change is a view
   *  switch, which is instant, not a layout transition. */
  viewKey: () => string;
}

/** How long after the last native divider move the drag counts as over. */
const DIVIDER_IDLE_MS = 160;
/** rAF does not run while the webview is hidden; publish anyway after this. */
const FLUSH_FALLBACK_MS = 100;

interface Gathered {
  input: Omit<GridSnapshotInput, "generation" | "animate">;
  bindings: Map<string, GridDividerBinding>;
  view: string;
}

/**
 * Drive the native grid from the web grid while the library has one. Returns
 * whether the grid is active (it has applied a snapshot and the web chrome is
 * hidden).
 */
export function useNativeGrid(options: NativeGridOptions): Accessor<boolean> {
  askAvailability();
  const [active, setActive] = createSignal(false);

  createEffect(() => {
    const root = options.root();
    if (!available() || !root) return;
    untrack(() => runGrid(root, options, setActive));
  });

  return active;
}

function runGrid(
  root: HTMLElement,
  options: NativeGridOptions,
  setActive: (on: boolean) => void,
): void {
  let disposed = false;
  let generation = 0;
  let lastKey = "";
  let lastMotion: GridMotionKey | null = null;
  let latest: Gathered | null = null;
  let bindings = new Map<string, GridDividerBinding>();
  const lastRects = new Map<string, LayoutRect>();
  let flushFrame = 0;
  let flushTimer: ReturnType<typeof setTimeout> | null = null;
  /** See `settle`. */
  let forcePublish = false;
  let forceAnimate = false;
  let lastDividerMoveAt = Number.NEGATIVE_INFINITY;
  let dividerIdleTimer: ReturnType<typeof setTimeout> | null = null;
  let pendingDividerMove: { binding: GridDividerBinding; boundary: number } | null = null;
  let dividerFrame = 0;

  const [bounds, setBounds] = createSignal<GridBounds>(readBounds(root), { equals: sameBounds });
  const [theme, setTheme] = createSignal<GridTheme>(readGridTheme(root));
  const [gap, setGap] = createSignal(readGap(root));
  // With no pane mounted yet the header height is a fallback; measure again
  // once a web header exists.
  let headerMeasured = measureHeaderHeight(root) !== null;

  // ---- inputs ----------------------------------------------------------------

  const onWindowResize = (): void => {
    setBounds(readBounds(root));
  };
  const resizeObserver = new ResizeObserver(onWindowResize);
  resizeObserver.observe(root);
  window.addEventListener("resize", onWindowResize);

  const refreshTheme = (): void => {
    if (disposed) return;
    headerMeasured = measureHeaderHeight(root) !== null;
    setTheme(readGridTheme(root));
    setGap(readGap(root));
  };
  const unsubscribeTheme = subscribeThemeChange(() => refreshTheme());
  let lastFontSize = untrack(terminalFontSize);
  createEffect(() => {
    const size = terminalFontSize();
    if (size === lastFontSize) return;
    lastFontSize = size;
    refreshTheme();
  });
  // `projectAccent` is `--project-accent`, which the top row sets from the
  // active project's color. Read it again when that color changes — after a
  // microtask, so the top row's effect (same update) has written it.
  let lastAccent = untrack(() => projectColor(activeProjectSlug()));
  createEffect(() => {
    const accent = projectColor(activeProjectSlug());
    if (accent === lastAccent) return;
    lastAccent = accent;
    queueMicrotask(refreshTheme);
  });

  createEffect(() => {
    const crossProject = options.crossProjectMode() !== null;
    const currentBounds = bounds();
    const tree = options.tree();
    // A drag preview is project-view only: the spotlight has no drops.
    const preview = crossProject ? null : options.preview();
    const panes = collectGridPanes({
      surfaces: options.surfaces(),
      panes: runtimeLayoutStore.panes,
      crossProject,
      nativeBodies: true,
      lastRects,
      tabLabel: (tab) => resolveDisplayedTabLabel(tab) ?? "",
      orphanLabel: (sessionId, kind) => {
        const ctx = terminalStore.byId[sessionId]?.paneContext;
        if (kind === "shell") return kindDisplayLabel(kind);
        return resolveHarnessAutoLabel({
          kind,
          paneTitle: ctx?.paneTitle,
          windowName: ctx?.windowName,
          currentCommand: ctx?.currentCommand,
          fallbackLabel: kindDisplayLabel(kind),
        });
      },
      sessionStatus: (sessionId) => {
        const state = agentStore.sessions[sessionId]?.state ?? "idle";
        const unread =
          (state === "completed" || state === "errored") && !isAcknowledgedReactive(sessionId);
        return { state, unread };
      },
      parked: (sessionId) => parkedSessions().has(sessionId),
      lastPrompt: (sessionId) =>
        formatPromptPreview(terminalStore.byId[sessionId]?.lastPrompt?.text),
      fileDropTarget: dropTargetPaneId(),
      reviewLinked: (sessionId) => isReviewLinked(sessionId),
    });
    for (const pane of panes) {
      if (pane.visible && pane.rect) lastRects.set(pane.id, pane.rect);
    }
    const dividers = crossProject
      ? { dividers: [], bindings: new Map<string, GridDividerBinding>() }
      : gridDividers(tree, currentBounds);
    latest = {
      input: {
        bounds: currentBounds,
        gap: gap(),
        maximized: crossProject ? null : options.maximized(),
        // While the review picker (web) is open, no pane is focused for the
        // grid: a change to null makes it hand the keyboard to the webview,
        // so Enter / Escape reach the picker rather than a native terminal.
        // Closing the picker restores the real focus, and with it the
        // terminal's keyboard.
        focused: pendingReviewPicker() !== null ? null : focusedPaneId(),
        // Pane drag-and-drop works in the project view only, as on the web.
        dropTargets: !crossProject,
        drag: preview ? gridDrag(preview, tree) : null,
        panes,
        dividers: dividers.dividers,
        theme: theme(),
      },
      bindings: dividers.bindings,
      view: `${crossProject ? `x:${options.crossProjectMode()}` : options.viewKey()}`,
    };
    scheduleFlush();
  });

  // ---- publishing ------------------------------------------------------------

  function scheduleFlush(): void {
    if (flushFrame !== 0 || disposed) return;
    flushFrame = requestAnimationFrame(flush);
    flushTimer = setTimeout(flush, FLUSH_FALLBACK_MS);
  }

  /**
   * Publish the next snapshot even if nothing in it changed. A native drag
   * waits for the snapshot that answers its hover or drop (contracts 4 and
   * 5), and either can change nothing at all (a hover on the zone already
   * previewed, a refused move, a tab put back where it was) — so every drag
   * event is answered, with `animate` set so the grid settles the panes into
   * place.
   */
  function settle(animate: boolean): void {
    forcePublish = true;
    if (animate) forceAnimate = true;
    scheduleFlush();
  }

  function flush(): void {
    if (flushFrame !== 0) cancelAnimationFrame(flushFrame);
    if (flushTimer !== null) clearTimeout(flushTimer);
    flushFrame = 0;
    flushTimer = null;
    if (disposed || !latest) return;
    const force = forcePublish;
    const animateAnyway = forceAnimate;
    forcePublish = false;
    forceAnimate = false;
    const { input, view } = latest;
    const draft: GridSnapshotInput = { ...input, generation: 0, animate: null };
    const key = JSON.stringify(buildGridSnapshot(draft));
    if (key === lastKey && !force) return;
    const nextMotion = motionKey(draft, view);
    const gesture =
      performance.now() - lastDividerMoveAt < DIVIDER_IDLE_MS ||
      root.classList.contains("is-resizing") ||
      root.classList.contains(WINDOW_RESIZE_ACTIVE_CLASS);
    // Read only when it could be used: during gestures the web frames'
    // transition is switched off and would read as "none".
    const motion = lastMotion && !gesture ? readMotion(root) : null;
    let animate = decideAnimate({ previous: lastMotion, next: nextMotion, gesture, motion });
    if (
      animateAnyway &&
      lastMotion !== null &&
      lastMotion.view === nextMotion.view &&
      lastMotion.bounds === nextMotion.bounds
    ) {
      animate = motion;
    }
    lastKey = key;
    lastMotion = nextMotion;
    bindings = latest.bindings;
    generation += 1;
    const snapshot = buildGridSnapshot({ ...draft, generation, animate });
    const routed = new Set<string>();
    for (const pane of snapshot.panes) {
      for (const tab of pane.tabs) if (tab.nativeBody && tab.sessionId) routed.add(tab.sessionId);
    }
    void invoke<boolean>("native_grid_apply", { snapshot })
      .then((ok) => {
        if (disposed) return;
        if (ok !== true) {
          // The backend has no grid after all: leave the web grid as it is.
          stop();
          return;
        }
        setNativeSessions(routed);
        if (root.dataset.nativeGrid !== "1") {
          root.dataset.nativeGrid = "1";
          setActive(true);
          setGridActive(true);
        }
        requestScan();
      })
      .catch((error: unknown) => console.warn("[nativeGrid] apply failed", error));
  }

  // ---- events ----------------------------------------------------------------

  const drags = createGridDragHandler(settle);

  // While the native grid drags a pane or a tab it shrinks every other pane
  // (`drag-active`). Shell panes are see-through there — their terminal is
  // this web surface — so the web surfaces shrink in step, with the same
  // scale and timing the web drag used. The dragged pane's own surface is
  // left alone: the grid covers it with the mock card.
  const setDragShrink = (active: boolean, sourcePane: string | null): void => {
    for (const frame of root.querySelectorAll<HTMLElement>("[data-native-drag-source]")) {
      delete frame.dataset.nativeDragSource;
    }
    if (!active) {
      delete root.dataset.nativeDrag;
      return;
    }
    root.dataset.nativeDrag = "1";
    if (sourcePane === null) return;
    for (const frame of root.querySelectorAll<HTMLElement>(".terminal-surface-frame")) {
      if (frame.dataset.cellId === sourcePane) frame.dataset.nativeDragSource = "1";
    }
  };

  function markDividerGesture(): void {
    lastDividerMoveAt = performance.now();
    // Same signal the web divider gives: panes skip their position settle and
    // web terminals defer their refit until it clears.
    root.classList.add("is-resizing");
    if (dividerIdleTimer !== null) clearTimeout(dividerIdleTimer);
    dividerIdleTimer = setTimeout(() => {
      dividerIdleTimer = null;
      root.classList.remove("is-resizing");
    }, DIVIDER_IDLE_MS);
  }

  function applyDividerMove(): void {
    dividerFrame = 0;
    const move = pendingDividerMove;
    pendingDividerMove = null;
    if (!move || disposed) return;
    setSplitRatiosByBoundary({
      axis: move.binding.axis,
      leftLeafIds: move.binding.leftLeafIds,
      rightLeafIds: move.binding.rightLeafIds,
      visibleLeafIds: move.binding.visibleLeafIds,
      boundary: move.boundary,
    });
  }

  handleEvent = (event) => {
    if (disposed) return;
    switch (event.type) {
      case "focus":
        focusFromGrid(event.pane, event.tab);
        return;
      case "tab-select":
        setActiveTabId(event.pane, event.tab);
        return;
      case "tab-close":
        closeTab(event.pane, event.tab);
        return;
      case "tab-new":
        addTab(event.pane);
        return;
      case "pane-minimize":
        minimize(event.pane);
        return;
      case "pane-maximize-toggle":
        if (runtimeLayoutStore.panes[event.pane]) toggleMaximize(event.pane);
        return;
      case "pane-close":
        closePane(event.pane);
        return;
      case "divider-move": {
        const binding = bindings.get(dividerKey(pathOf(event), event.index));
        if (!binding || !Number.isFinite(event.position)) return;
        markDividerGesture();
        // Coalesce to one store update per frame, like the web divider.
        pendingDividerMove = { binding, boundary: event.position / LAYOUT_UNIT };
        if (dividerFrame === 0) dividerFrame = requestAnimationFrame(applyDividerMove);
        return;
      }
      case "divider-reset": {
        const binding = bindings.get(dividerKey(pathOf(event), event.index));
        if (!binding) return;
        setSplitRatiosByBoundary({
          axis: binding.axis,
          leftLeafIds: binding.leftLeafIds,
          rightLeafIds: binding.rightLeafIds,
          visibleLeafIds: binding.visibleLeafIds,
          boundary: (binding.pairStart + binding.pairEnd) / 2,
        });
        return;
      }
      case "key":
        replayNativeKey(event);
        return;
      case "context-menu":
        openTabMenu(root, event.pane, event.tab, event.x, event.y);
        return;
      case "pane-drop":
        drags.paneDrop(event);
        return;
      case "tab-move": {
        const tab = idOf(event.tab);
        const fromPane = idOf(event.fromPane);
        const toPane = idOf(event.toPane);
        const toIndex = event.toIndex;
        drags.drop(() => {
          if (tab && fromPane && toPane && typeof toIndex === "number") {
            moveTab(tab, fromPane, toPane, toIndex);
          }
        });
        return;
      }
      case "tab-detach":
        drags.tabDetach(event);
        return;
      case "drag-active":
        setDragShrink(
          event.active === true,
          event.kind === "pane" ? (idOf(event.source) ?? null) : null,
        );
        return;
      case "drag-hover":
        drags.hover(event);
        return;
      case "drag-end":
        drags.end(event.committed === true);
        return;
      case "pane-review": {
        const pane = idOf(event.pane);
        if (pane) startReview(pane, idOf(event.tab) ?? undefined);
        return;
      }
      case "tab-rename": {
        const pane = idOf(event.pane);
        const tab = idOf(event.tab);
        // `setTabLabel` trims and clears on an empty label.
        if (pane && tab && typeof event.label === "string") setTabLabel(pane, tab, event.label);
        // The edit ends natively; answer it even when the label is unchanged.
        settle(false);
        return;
      }
      default:
        return;
    }
  };

  // ---- overlays --------------------------------------------------------------

  let lastScanAt = Number.NEGATIVE_INFINITY;
  let scanTimer: ReturnType<typeof setTimeout> | null = null;
  let lastOverlays = "";

  function scan(): void {
    scanTimer = null;
    if (disposed || root.dataset.nativeGrid !== "1") return;
    if (document.visibilityState === "hidden") return;
    lastScanAt = performance.now();
    // Cheap check for moves no observer reports (the canvas shifting with the
    // window or the sidebar).
    setBounds(readBounds(root));
    if (!headerMeasured && measureHeaderHeight(root) !== null) refreshTheme();
    const b = untrack(bounds);
    const overlays = findGridOverlays(root, {
      left: b.x,
      top: b.y,
      right: b.x + b.width,
      bottom: b.y + b.height,
    });
    const key = `${overlays.holes.join(",")}|${overlays.veils.join(",")}`;
    if (key === lastOverlays) return;
    lastOverlays = key;
    void invoke("native_grid_set_overlays", {
      holes: overlays.holes,
      veils: overlays.veils,
    }).catch(() => {});
  }

  /** Scan soon: at most every `SCAN_MIN_INTERVAL_MS`, never per frame — with
   *  a dialog open that was thousands of hit tests a frame. */
  function requestScan(): void {
    if (scanTimer !== null || disposed) return;
    const wait = Math.max(0, SCAN_MIN_INTERVAL_MS - (performance.now() - lastScanAt));
    scanTimer = setTimeout(scan, wait);
  }

  // Anything that adds, removes or restyles DOM may have put an overlay over
  // the grid (or taken one away).
  const mutations = new MutationObserver(() => requestScan());
  mutations.observe(document.body, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: ["class", "style", "hidden", "open", "aria-hidden", "data-expanded"],
  });
  // Heartbeat for changes no observer sees (pure `:hover` styling).
  const heartbeat = setInterval(requestScan, SCAN_IDLE_INTERVAL_MS);

  // ---- teardown --------------------------------------------------------------

  function stop(): void {
    if (disposed) return;
    disposed = true;
    if (flushFrame !== 0) cancelAnimationFrame(flushFrame);
    if (flushTimer !== null) clearTimeout(flushTimer);
    if (dividerFrame !== 0) cancelAnimationFrame(dividerFrame);
    if (dividerIdleTimer !== null) {
      clearTimeout(dividerIdleTimer);
      root.classList.remove("is-resizing");
    }
    if (scanTimer !== null) clearTimeout(scanTimer);
    drags.dispose();
    clearInterval(heartbeat);
    mutations.disconnect();
    resizeObserver.disconnect();
    window.removeEventListener("resize", onWindowResize);
    unsubscribeTheme();
    handleEvent = null;
    setNativeSessions(new Set<string>());
    delete root.dataset.nativeGrid;
    setDragShrink(false, null);
    setActive(false);
    setGridActive(false);
    void invoke("native_grid_destroy").catch(() => {});
  }

  onCleanup(stop);
}
