/**
 * Native grid — the web side of `native/PLAN.md` (backend
 * `src-tauri/src/native_term.rs`).
 *
 * The native library is required (contract 9: `native_grid_status`; without
 * it the app shows its error screen instead of the grid). One native view
 * layered over the window draws every pane's frame, header, tabs and
 * dividers, and the body of every pane whose tab has a live session — agent
 * and shell alike (contract 7): a Ghostty terminal fed straight from tmux.
 * This module:
 *
 *   - builds the grid snapshot (contracts 1, 4, 5, 6 and 7) from the layout
 *     store, the terminal surface projection, the divider geometry, agent
 *     state, the review-link state, the drag preview, the panes
 *     entering (`paneMotion.ts`) and the theme — the CSS custom properties
 *     the panes are painted with, and the grid's design tokens for motion,
 *     elevation, dimming and metrics (`GRID_TOKENS`, `readGridStyle`) — and
 *     publishes it coalesced to one per animation frame (`useNativeGrid`),
 *     animated on the web panes' clock;
 *   - turns the grid's events (contracts 3, 4 and 5) into store calls — a
 *     native drag that settles on a zone shows its landing preview
 *     (`paneDnD.ts` `setExternalDragPreview`);
 *   - keeps what the native terminals report about themselves (contract 7:
 *     search results, scrolled-up state) for the panes, hands a file drop on
 *     a pane to its session's paste (`fileDrop.ts`) and a right-click on a
 *     native body to its pane (`NATIVE_PANE_CONTEXT_MENU_EVENT`), and runs native
 *     searches (`nativeGridSearch`, `landOnNativeMatch`);
 *   - reports the web elements painted over the grid (menus, dialogs,
 *     tooltips, in-pane overlays) so the grid cuts them out.
 *
 * The web layout store stays the owner of layout state (`nativeGridActive`
 * once the grid has applied a snapshot). Pane bodies stay web UI: each tab's `TerminalPane` (`terminal-pane.tsx`) draws no terminal
 * but owns spawn, reattach and recovery and the pane's overlays, and a tab
 * without a session yet is drawn by the web under the grid's transparent
 * body. A parked pane (`surfaces.tsx`) goes out with `nativeBody: false`, so
 * the grid destroys its terminals and the backend stops routing to them;
 * shown again, the backend seeds the recreated terminal from tmux.
 */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { batch, createEffect, createSignal, onCleanup, untrack, type Accessor } from "solid-js";
import { createStore, unwrap } from "solid-js/store";
import { toast } from "solid-sonner";
import { notifyGridPress } from "./gridPress";

import { pendingReviewPicker } from "../components/terminal-grid/review-picker-store";
import { startReview } from "../components/terminal-grid/review-spawn";
import { openTabMenu } from "../components/terminal-grid/tab-menu-store";
import { requestTerminalKill } from "../components/terminal-grid/utils";
import { agentStore, isAcknowledgedReactive, markAcknowledged } from "../stores/agentStore";
import { broadcastMemberIds, isBroadcastActive, isBroadcastMember } from "./broadcastStore";
import type { AgentState } from "../stores/agentStore";
import { activeProjectSlug, projectBySlug, projectColor } from "../stores/projectStore";
import { isReviewLinked } from "../stores/reviewLinkStore";
import {
  LAYOUT_UNIT,
  addCellTab,
  focusedPaneId,
  maximizeAnim,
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
import { markOutput, terminalStore } from "../stores/terminalStore";
import { initUsage, usageReport } from "../stores/usageStore";
import { doppelAttribution, doppelItemForSession } from "./doppel";
import { doppelSpaceOpen } from "./doppelSpace";
import { paneUsage, type PaneUsage } from "./paneUsage";
import { kindDisplayLabel, type AgentKind } from "./agentKind";
import { pasteDroppedPaths } from "./fileDrop";
import { copySessionReference } from "./sessionReference";
import { gridCommands, pressCommand } from "./suggestedCommands";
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
import { enteringPaneIds } from "./paneMotion";
import { formatPromptPreview } from "./promptPreview";
import { resolveSpawnWorktree } from "./resolveSpawnWorktree";
import { resolveDisplayedTabLabel, resolveHarnessAutoLabel } from "./terminalTabLabel";
import type { TerminalSurfaceDescriptor } from "./terminalSurfaceProjection";
import { extractSnippet } from "./terminalSnippet";
import { getCurrentTerminalPalette, subscribeThemeChange } from "./theme/themeController";
import { activateView, crossProjectViewMode } from "./viewActivation";
import { TERMINAL_BOLD_IS_BRIGHT, TERMINAL_LINE_HEIGHT, terminalFontSize } from "./terminalFont";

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

/** A CSS transition's timing; `delayMs` only when it has one. */
export interface GridTiming extends GridAnimate {
  delayMs?: number;
}

/**
 * Contract 6: the web's pane motion, read from the tokens the web panes move
 * with (`GRID_TOKENS`, `styles.css`), so the native grid moves on the same
 * clock. Every entry is absent under `prefers-reduced-motion` (the web drops
 * these motions then).
 */
export interface GridMotion {
  /** A reflow (split, close, minimize, move): `--pane-move`, `--pane-ease`. */
  move?: GridAnimate;
  /** Maximize / restore: `--pane-zoom`, `--pane-ease`. */
  zoom?: GridAnimate;
  /** The drag preview reflow: `--pane-drag-reflow`, `--pane-ease`. */
  dragReflow?: GridAnimate;
  /** Every other pane while one is dragged: `--dnd-pane-shrink`, on
   *  `move`'s clock. */
  dragShrink?: GridAnimate & { scale: number };
  /** A pane that joined the grid (`pane.entering`): `--pane-enter`, from
   *  `--pane-enter-opacity` and `--pane-enter-scale` (about the pane's
   *  centre) to 1. */
  enter?: GridAnimate & { opacity: number; scale: number };
  /** Siblings of the maximized pane fade out and sink to `scale` (`out`, the
   *  scale on `zoom`'s clock), and rise back in on restore (`in`):
   *  `--pane-sibling-*`, `--pane-fade-ease`. */
  maximizeSiblings?: { scale: number; out: GridTiming; in: GridTiming };
  /** Focus changes: the frame's edge (`--pane-border-fade`) and shadow
   *  (`--pane-elevation-fade`, `--pane-elevation-ease`). */
  border?: GridAnimate;
  shadow?: GridAnimate;
  /** The unfocused panes' header and body dim (`headerDimOpacity`,
   *  `bodyDimOpacity`): `--pane-dim-fade`. */
  dim?: GridAnimate;
  /** The header controls' rest ↔ shown opacity (`headerControlsOpacity`):
   *  `--pane-controls-fade`. */
  controls?: GridAnimate;
  /** A web overlay opening or closing over the grid: the terminals fade out
   *  of its cut-out, and back in, as it fades (`--overlay-fade`). */
  overlay?: GridAnimate;
}

/** One `box-shadow` layer (outer), CSS pixels. `color` is opaque; its alpha
 *  is `opacity`. */
export interface GridShadow {
  x: number;
  y: number;
  blur: number;
  spread: number;
  color: string;
  opacity: number;
}

export interface GridTab {
  id: string;
  sessionId: string | null;
  label: string;
  state: AgentState;
  unread: boolean;
  /** The grid draws this tab's body (a native terminal); false: web body. */
  nativeBody: boolean;
  /** Contract 4: the tab's tooltip text (its label and prompt preview, one
   *  per line; in the spotlight its project's name first). Absent when there
   *  is none. */
  tooltip?: string;
  /** Contract 4: double-click on the label edits it in place (`tab-rename`). */
  renamable?: boolean;
  /** Contract 10: the commands the tab's agent suggested
   *  (`lib/suggestedCommands.ts`). The grid draws a run button after each
   *  where it shows in the terminal; a press sends `command-press`. Absent
   *  when there are none. */
  commands?: GridCommand[];
}

/** Contract 10: one suggested command of a tab. */
export interface GridCommand {
  /** Its place in the suggestion, which `command-press` names. */
  index: number;
  /** What the grid looks for on screen: the command's first line. */
  text: string;
  /** Its menu is open: the grid draws the button pressed. */
  open?: boolean;
  /** What a click does ("Run in a terminal"), once the user chose where:
   *  the button's tip. Absent: a click opens the menu. */
  run?: string;
}

/** Contract 4: a pane's highlight state, drawn by the grid: the pane's
 *  session in a cross-harness review pair (`isReviewLinked`). The grid draws
 *  a file drag over a pane by itself. */
export type GridHighlight = "review-link";

export interface GridPane {
  id: string;
  /** Layout cell backing a per-session spotlight tile. */
  cellId?: string;
  rect: LayoutRect;
  kind: AgentKind;
  visible: boolean;
  activeTabId: string;
  tabs: GridTab[];
  /** Contract 4: the header's empty area and its tabs start drags. */
  draggable: boolean;
  /** Contract 4: absent when the pane is not highlighted. */
  highlight?: GridHighlight;
  /** Contract 5: the header shows the review and link buttons. Absent when false. */
  reviewable?: boolean;
  /** Readouts for the active session in the project view. */
  doppelAttribution?: string;
  usage?: PaneUsage;
  /** Contract 6: the pane just joined the grid and plays `motion.enter`.
   *  Present only while it does, and only on a shown pane. */
  entering?: boolean;
  /** Contract 9: a pane of the cross-project spotlight. Its header is a
   *  title only and its only events are `focus` and the body's menu. Absent
   *  when false. */
  spotlight?: boolean;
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
  border: string;
  borderFocused: string;
  headerText: string;
  headerTextMuted: string;
  tabActive: string;
  tabHover: string;
  tabIdle: string;
  accent: string;
  /** `--project-accent`: the file-drop target's ring and glow. */
  projectAccent: string;
  danger: string;
  stateWaiting: string;
  stateCompleted: string;
  radius: number;
  headerHeight: number;
  headerDimOpacity: number;
  chromeFontFamily: string;
  chromeFontSize: number;
  terminal: TerminalAppearance;
  // Contract 6 (dev's pane design).
  /** Opacity of an unfocused pane's body while some pane is focused. */
  bodyDimOpacity: number;
  /** Rest opacity of the header controls (`+` and the right-hand buttons);
   *  1 while the pane is hovered or focused. */
  headerControlsOpacity: number;
  /** Inset of the body from the frame's left, right and bottom edge (the
   *  frame's border plus the body's own offset). Top is `headerHeight`. */
  bodyInset: number;
  /** `--pane-shadow`, `--pane-shadow-focus`, `--pane-shadow-lift`, as CSS
   *  `box-shadow` lists of outer layers (`formatBoxShadow`): `0px 1px 2px 0px
   *  rgba(0, 0, 0, 0.5), …`, colors resolved to `rgba()`. */
  paneShadow: string;
  paneShadowFocused: string;
  paneShadowLift: string;
  /** Header fill of a review-linked pane, at rest and while one is hovered. */
  headerReviewLink: string;
  headerReviewLinkHover: string;
  motion: GridMotion;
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
  cellId?: string;
  /** Null when the pane has never had geometry (minimized before first shown). */
  rect: LayoutRect | null;
  kind: AgentKind;
  visible: boolean;
  activeTabId: string;
  tabs: GridTab[];
  draggable?: boolean;
  highlight?: GridHighlight | null;
  reviewable?: boolean;
  /** Readouts for the active session in the project view. */
  doppelAttribution?: string;
  usage?: PaneUsage;
  entering?: boolean;
  spotlight?: boolean;
}

export interface GridSnapshotInput {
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
 *   - there are no dividers while a pane is maximized (nothing to resize
 *     when one pane fills the canvas);
 *   - a tab's `tooltip` is present only when it has text, and a pane's
 *     `highlight` only while the pane is shown;
 *   - a pane's `reviewable` is present only when true, and its `entering`
 *     only while true on a shown pane;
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
        if (tab.commands?.length) out.commands = tab.commands;
        return out;
      }),
      draggable: pane.draggable === true,
    };
    if (visible && pane.highlight) out.highlight = pane.highlight;
    if (pane.reviewable === true) out.reviewable = true;
    if (visible && pane.spotlight !== true) {
      if (pane.doppelAttribution) out.doppelAttribution = pane.doppelAttribution;
      if (pane.usage) out.usage = pane.usage;
    }
    if (visible && pane.entering === true) out.entering = true;
    if (pane.spotlight === true) out.spotlight = true;
    if (pane.cellId !== undefined) out.cellId = pane.cellId;
    panes.push(out);
  }
  const shown = new Set(panes.filter((pane) => pane.visible).map((pane) => pane.id));
  const maximized = input.maximized !== null && shown.has(input.maximized) ? input.maximized : null;
  const focused = input.focused !== null && shown.has(input.focused) ? input.focused : null;
  const snapshot: GridSnapshot = {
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
  /** Last rect each pane was shown at, for panes hidden now. */
  lastRects: ReadonlyMap<string, LayoutRect>;
  tabLabel: (tab: GridTabSource) => string;
  /** Label of a session that has no layout tab (cross-project orphan). */
  orphanLabel: (sessionId: string, kind: AgentKind) => string;
  sessionStatus: (sessionId: string) => { state: AgentState; unread: boolean };
  /** Sessions whose pane is parked (`surfaces.tsx`): no native body. */
  parked?: (sessionId: string) => boolean;
  /** The session's last prompt, which the tab tooltip previews. */
  lastPrompt?: (sessionId: string) => string | undefined;
  /** A project's name, which a spotlight pane's tooltips start with. */
  projectName?: (slug: string) => string | undefined;
  /** Whether the session is in a cross-harness review link. */
  reviewLinked?: (sessionId: string) => boolean;
  doppelAttribution?: (sessionId: string) => string | undefined;
  sessionUsage?: (sessionId: string) => PaneUsage | undefined;
  /** The commands the session's agent suggested (contract 10). */
  suggestedCommands?: (sessionId: string, kind: AgentKind) => GridCommand[] | undefined;
  /** Panes playing their entrance (`paneMotion.ts` `enteringPaneIds`). */
  entering?: ReadonlySet<string>;
}

/**
 * A tab's tooltip: the label (in uppercase) over the prompt preview, under
 * the project's name when one is given (the spotlight). Undefined when all
 * are empty.
 */
export function tabTooltip(
  label: string,
  prompt: string | undefined,
  project?: string,
): string | undefined {
  const lines = [project?.trim() ?? "", label.trim().toUpperCase(), prompt?.trim() ?? ""].filter(
    (line) => line !== "",
  );
  return lines.length > 0 ? lines.join("\n") : undefined;
}

/**
 * Group the surface projection into grid panes. Every pane with a mounted
 * surface is included — visible or not — so a pane that is merely hidden
 * (another project in front, minimized) keeps its native terminal and coming
 * back is instant. Every tab with a session is a native body, whatever the
 * pane runs (contract 7: shells too), unless its pane is parked: then the
 * grid drops its terminal until the pane is shown again. A tab without a
 * session yet stays a web body. Geometry, visibility and maximize come from
 * the projection, which already folds in the drag preview, the cross-project
 * spotlight and minimize.
 *
 * Layout panes drag and their tabs rename in the project view; the
 * cross-project spotlight's panes do neither: they are `spotlight` panes
 * (read-only chrome), whose tooltips name their project. Highlight: a review
 * link of the active session (project view only); the grid draws a file
 * drag's look itself. A layout agent pane whose active tab has a session is
 * `reviewable` in the project view (its header shows the review and link
 * buttons).
 */
export function collectGridPanes(args: CollectGridPanesArgs): GridPaneInput[] {
  const groups = new Map<string, TerminalSurfaceDescriptor[]>();
  for (const surface of args.surfaces) {
    const tile = args.crossProject && surface.visible && surface.rect !== null && surface.cellId;
    const key = tile
      ? `spotlight:${surface.sessionId ?? surface.key}`
      : (surface.cellId ?? surface.key);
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
    const sources: readonly GridTabSource[] =
      layout && !args.crossProject
        ? layout.tabs
        : group.map((surface) => {
            const tab = layout?.tabs.find((item) => item.id === surface.tabId);
            return { ...tab, id: surface.tabId ?? surface.key, sessionId: surface.sessionId };
          });
    if (sources.length === 0) continue;
    const preferredTab = args.crossProject
      ? (shown?.tabId ?? layout?.activeTabId)
      : layout?.activeTabId;
    const activeTabId = sources.find((tab) => tab.id === preferredTab)?.id ?? sources[0].id;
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
        nativeBody: sessionId !== null && args.parked?.(sessionId) !== true,
        renamable: interactive,
      };
      const project =
        args.crossProject && group[0].projectSlug
          ? args.projectName?.(group[0].projectSlug)
          : undefined;
      const tooltip = tabTooltip(
        label,
        sessionId ? args.lastPrompt?.(sessionId) : undefined,
        project,
      );
      if (tooltip) out.tooltip = tooltip;
      // Run buttons only where the chrome is live (not the spotlight): a
      // press may open a shell pane next to the agent's.
      const commands =
        interactive && sessionId ? args.suggestedCommands?.(sessionId, kind) : undefined;
      if (commands?.length) out.commands = commands;
      return out;
    });
    const activeSession = tabs.find((tab) => tab.id === activeTabId)?.sessionId ?? null;
    const sessionInProjectView = shown && !args.crossProject && kind !== "shell" && activeSession;
    const attribution = sessionInProjectView
      ? args.doppelAttribution?.(sessionInProjectView)
      : undefined;
    const usage = sessionInProjectView ? args.sessionUsage?.(sessionInProjectView) : undefined;
    const highlight: GridHighlight | null =
      !args.crossProject && activeSession !== null && args.reviewLinked?.(activeSession)
        ? "review-link"
        : null;
    out.push({
      id,
      ...(cellId !== undefined && id !== cellId ? { cellId } : {}),
      rect,
      kind,
      visible: shown !== undefined,
      activeTabId,
      tabs,
      draggable: interactive,
      highlight,
      reviewable: interactive && kind !== "shell" && activeSession !== null,
      ...(attribution ? { doppelAttribution: attribution } : {}),
      ...(usage ? { usage } : {}),
      // A layout pane's entrance (`paneMotion.ts`).
      entering: cellId !== undefined && args.entering?.has(cellId) === true,
      ...(args.crossProject ? { spotlight: true } : {}),
    });
  }
  return out;
}

// ---- dividers -------------------------------------------------------------------

/** Width of the snapshot rectangle centered on a split, in CSS pixels. */
export const DIVIDER_HIT_PX = 6;

/** What the store needs to move one divider: the inputs of
 *  `setSplitRatiosByBoundary`. */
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
 * layout units, plus the binding each one needs to move: one between every
 * pair of adjacent siblings at every split. Ids follow the leaves on each
 * side, so a boundary keeps its id while the tree reshapes around it.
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
 * The design tokens the native grid takes its look from: custom properties on
 * `:root` in `styles.css` (a theme scope may override them — the light theme
 * overrides the shadows). The web surfaces under the native panes move with
 * the same tokens, so the two cannot drift; the grid reads nothing else off
 * the CSS. Durations are CSS times, easings CSS timing functions, the rest
 * plain numbers, lengths or colors.
 */
export const GRID_TOKENS = {
  // Motion (contract 6).
  /** The one curve every pane move runs on. */
  ease: "--pane-ease",
  /** A reflow: split, close, minimize, move. */
  move: "--pane-move",
  /** Maximize / restore. */
  zoom: "--pane-zoom",
  /** The drag preview's reflow. */
  dragReflow: "--pane-drag-reflow",
  /** Every other pane's scale while one is dragged (on `move`'s clock). */
  dragShrink: "--dnd-pane-shrink",
  /** A pane joining the grid: duration, and the opacity and scale it starts
   *  from (`@keyframes pane-enter`). */
  enter: "--pane-enter",
  enterOpacity: "--pane-enter-opacity",
  enterScale: "--pane-enter-scale",
  /** Maximize: the other panes sink to this scale (on `zoom`'s clock) and
   *  fade out over `siblingOut`; restore: they fade back in over `siblingIn`
   *  after `siblingInDelay`. */
  siblingScale: "--pane-sibling-scale",
  siblingOut: "--pane-sibling-out",
  siblingIn: "--pane-sibling-in",
  siblingInDelay: "--pane-sibling-in-delay",
  /** The curve of the focus cross-fades (edge, dim, controls, siblings). */
  fadeEase: "--pane-fade-ease",
  /** Focus changes: the frame's edge color. */
  borderFade: "--pane-border-fade",
  /** Focus changes: the frame's shadow. */
  elevationFade: "--pane-elevation-fade",
  elevationEase: "--pane-elevation-ease",
  /** The unfocused panes' recede. */
  dimFade: "--pane-dim-fade",
  /** The header controls' rest ↔ shown fade. */
  controlsFade: "--pane-controls-fade",
  /** A web overlay opening or closing over the grid. */
  overlayFade: "--overlay-fade",
  // Elevation and recede.
  shadow: "--pane-shadow",
  shadowFocus: "--pane-shadow-focus",
  shadowLift: "--pane-shadow-lift",
  headerDimOpacity: "--pane-header-dim-opacity",
  bodyDimOpacity: "--pane-body-dim-opacity",
  controlsOpacity: "--pane-controls-opacity",
  // Geometry.
  gap: "--pane-gap",
  radius: "--pane-radius",
  /** The frame's edge; the header and the body sit inside it. */
  borderWidth: "--pane-border-width",
  /** The header strip, frame border excluded. */
  headerHeight: "--pane-header-height",
  /** The body's inset from the frame's border on the left, right and bottom. */
  bodyInset: "--pane-body-inset",
  /** The tab label size. */
  tabFontSize: "--pane-tab-font-size",
  // Colors.
  reviewLinkHeader: "--pane-review-link-header",
  reviewLinkHeaderHover: "--pane-review-link-header-hover",
  /** `r g b` channels of the pane and tab drag accent. */
  accent: "--accent-split",
} as const;

/** One token's computed value, trimmed; `""` when it is not defined. */
export type TokenReader = (name: string) => string;

/** The tokens as `el` (the grid root; else the document) inherits them. */
export function tokenReader(el: Element = document.documentElement): TokenReader {
  const style = getComputedStyle(el);
  return (name) => style.getPropertyValue(name).trim();
}

/**
 * The web's pane motion (contract 6) from its tokens. An entry whose duration
 * is under a millisecond does not run and is left out; one whose tokens are
 * missing or unreadable takes `FALLBACK_MOTION`'s. `delayMs` appears only
 * when it is at least a millisecond.
 */
export function readGridMotion(read: TokenReader): GridMotion {
  const T = GRID_TOKENS;
  const time = (token: string): number | null => {
    const ms = parseTimeMs(read(token));
    return Number.isFinite(ms) ? ms : null;
  };
  const number = (token: string): number | null => {
    const n = Number.parseFloat(read(token));
    return Number.isFinite(n) ? n : null;
  };
  /** `{durationMs, easing}`; null when it does not run. */
  const timing = (
    duration: string,
    easing: string,
    fallback: GridAnimate | undefined,
  ): GridAnimate | null => {
    const ms = time(duration);
    const curve = parseCubicBezier(read(easing));
    if (ms === null || !curve) return fallback ?? null;
    return ms < 1 ? null : { durationMs: Math.round(ms), easing: curve };
  };
  const F = FALLBACK_MOTION;
  const motion: GridMotion = {};
  const move = timing(T.move, T.ease, F.move);
  if (move) motion.move = move;
  const zoom = timing(T.zoom, T.ease, F.zoom);
  if (zoom) motion.zoom = zoom;
  const dragReflow = timing(T.dragReflow, T.ease, F.dragReflow);
  if (dragReflow) motion.dragReflow = dragReflow;
  const shrink = number(T.dragShrink) ?? F.dragShrink?.scale;
  if (move && shrink !== undefined) motion.dragShrink = { ...move, scale: shrink };
  const enter = timing(T.enter, T.ease, F.enter);
  if (enter) {
    motion.enter = {
      ...enter,
      opacity: number(T.enterOpacity) ?? F.enter?.opacity ?? 0,
      scale: number(T.enterScale) ?? F.enter?.scale ?? 1,
    };
  }
  const out = timing(T.siblingOut, T.fadeEase, F.maximizeSiblings?.out);
  const back: GridTiming | null = timing(T.siblingIn, T.fadeEase, F.maximizeSiblings?.in);
  const sunk = number(T.siblingScale) ?? F.maximizeSiblings?.scale;
  if (out && back && sunk !== undefined) {
    const delay = time(T.siblingInDelay) ?? F.maximizeSiblings?.in.delayMs ?? 0;
    const restore: GridTiming = { durationMs: back.durationMs, easing: back.easing };
    if (delay >= 1) restore.delayMs = Math.round(delay);
    motion.maximizeSiblings = {
      scale: sunk,
      out: { durationMs: out.durationMs, easing: out.easing },
      in: restore,
    };
  }
  const border = timing(T.borderFade, T.fadeEase, F.border);
  if (border) motion.border = border;
  const shadow = timing(T.elevationFade, T.elevationEase, F.shadow);
  if (shadow) motion.shadow = shadow;
  const dim = timing(T.dimFade, T.fadeEase, F.dim);
  if (dim) motion.dim = dim;
  const controls = timing(T.controlsFade, T.fadeEase, F.controls);
  if (controls) motion.controls = controls;
  const overlay = timing(T.overlayFade, T.fadeEase, F.overlay);
  if (overlay) motion.overlay = overlay;
  return motion;
}

/** What kind of layout change a snapshot shows, for its `animate`. */
export interface LayoutMotionContext {
  /** A native drag is active (`data-native-drag` on the grid root) or a drag
   *  preview shows (`drag` in the snapshot). */
  dragging: boolean;
  /** A maximize / restore is animating (`.maximize-anim`). */
  maximizing: boolean;
}

/** The motion the web gives that kind of change: the drag preview reflow,
 *  the maximize zoom, or a plain reflow. Null when there is none (reduced
 *  motion). */
export function layoutMotion(motion: GridMotion, ctx: LayoutMotionContext): GridAnimate | null {
  if (ctx.dragging) return motion.dragReflow ?? motion.move ?? null;
  if (ctx.maximizing) return motion.zoom ?? motion.move ?? null;
  return motion.move ?? null;
}

/** Everything a snapshot transition can be judged by. */
export interface GridMotionKey {
  /** Visible panes, their rects and the maximized pane. */
  geometry: string;
  bounds: string;
  /** What the grid shows: `<project>|<worktree scope>`, or the spotlight. */
  view: string;
}

/**
 * Whether two views show the same panes in the same frames: the same project
 * (or the same spotlight). Only the worktree scope may differ. The web keeps
 * a pane's surface mounted across a scope switch, so the panes that stay
 * glide to their new rects (`.surface-motion`); across a project switch every
 * frame is new and lands in place.
 */
export function sameView(a: string, b: string): boolean {
  const project = (view: string): string => view.split("|")[0];
  return project(a) === project(b);
}

/**
 * `animate` for a snapshot following `previous`: the web frames' motion when
 * the layout itself moved (split, close, minimize, restore, maximize, a
 * worktree scope switch), null for the first snapshot, during a divider drag
 * or a window resize (the grid tracks those 1:1), when the canvas moved or
 * resized, when the project or the spotlight switched (instant on the web
 * too), and when nothing moved.
 */
export function decideAnimate(args: {
  previous: GridMotionKey | null;
  next: GridMotionKey;
  gesture: boolean;
  motion: GridAnimate | null;
}): GridAnimate | null {
  const { previous, next } = args;
  if (!previous || args.gesture || !args.motion) return null;
  if (previous.bounds !== next.bounds || !sameView(previous.view, next.view)) return null;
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
 * Parse a computed CSS color: hex, `rgb()`/`rgba()` and `hsl()`/`hsla()`
 * (comma or space syntax), `color(srgb | srgb-linear | display-p3 …)`,
 * `oklab()`, `oklch()`, `transparent`. Null for anything else (`lab()`, named
 * colors, `var()`); `resolveCssColor` lets the engine resolve those.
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
  else if (/^(rgba?|hsla?)$/.test(name) && parts.length === 4) alpha = num(parts[3]);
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
    case "hsl":
    case "hsla": {
      // Saturation and lightness: percentages, or bare numbers meaning them.
      const pct = (token: string | undefined): number =>
        token?.endsWith("%") ? num(token) : num(token) / 100;
      const h = (((hue(parts[0]) % 360) + 360) % 360) / 30;
      const s = clamp01(pct(parts[1]));
      const l = clamp01(pct(parts[2]));
      const a = s * Math.min(l, 1 - l);
      const f = (n: number): number => {
        const k = (n + h) % 12;
        return (l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))) * 255;
      };
      rgb = [f(0), f(8), f(4)];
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

/** `#rrggbb` of an (assumed opaque) color. */
export function toHex(color: Rgba): string {
  const hex = (n: number): string =>
    Math.round(Math.min(255, Math.max(0, n)))
      .toString(16)
      .padStart(2, "0");
  return `#${hex(color[0])}${hex(color[1])}${hex(color[2])}`;
}

let rasterContext: CanvasRenderingContext2D | null | undefined;

/** A 1 × 1 canvas to let the engine resolve colors with (null without one). */
function raster(): CanvasRenderingContext2D | null {
  if (rasterContext !== undefined) return rasterContext;
  try {
    const el = document.createElement("canvas");
    el.width = 1;
    el.height = 1;
    rasterContext = el.getContext("2d", { willReadFrequently: true });
  } catch {
    rasterContext = null;
  }
  return rasterContext;
}

/** Any color the engine paints, via a canvas: its serialized `fillStyle`
 *  (exact) or else one rasterized pixel. Null when the engine rejects it. */
function resolveViaCanvas(css: string): Rgba | null {
  const ctx = raster();
  if (!ctx) return null;
  // An invalid fillStyle is ignored, so it would keep the previous value:
  // a color that leaves both sentinels in place is not a color.
  ctx.fillStyle = "#010203";
  ctx.fillStyle = css;
  const first = String(ctx.fillStyle);
  ctx.fillStyle = "#040506";
  ctx.fillStyle = css;
  if (first === "#010203" && String(ctx.fillStyle) === "#040506") return null;
  const serialized = parseCssColor(String(ctx.fillStyle));
  if (serialized) return serialized;
  ctx.clearRect(0, 0, 1, 1);
  ctx.fillRect(0, 0, 1, 1);
  const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data;
  return a === 0 ? [0, 0, 0, 0] : [r, g, b, a / 255];
}

const resolvedColors = new Map<string, Rgba | null>();
const RESOLVED_COLORS_MAX = 512;

/**
 * Any CSS color string as `[r, g, b, a]`: the syntaxes `parseCssColor` knows
 * directly, everything else (named colors, `lab()`, `lch()`, `hwb()`, …)
 * resolved by the engine. Null when it is not a color. Cached by input.
 */
export function resolveCssColor(value: string | undefined | null): Rgba | null {
  const css = value?.trim();
  if (!css) return null;
  const cached = resolvedColors.get(css);
  if (cached !== undefined) return cached;
  const out = parseCssColor(css) ?? resolveViaCanvas(css);
  if (resolvedColors.size >= RESOLVED_COLORS_MAX) resolvedColors.clear();
  resolvedColors.set(css, out);
  return out;
}

/** Outer shadow layers as a CSS `box-shadow` list (`none` for none). */
export function formatBoxShadow(layers: readonly GridShadow[]): string {
  if (layers.length === 0) return "none";
  return layers
    .map((layer) => {
      const [r, g, b] = (parseCssColor(layer.color) ?? [0, 0, 0, 1]).map((n) => Math.round(n));
      return `${layer.x}px ${layer.y}px ${layer.blur}px ${layer.spread}px rgba(${r}, ${g}, ${b}, ${layer.opacity})`;
    })
    .join(", ");
}

/** Split on whitespace outside parentheses. */
function splitTokens(value: string): string[] {
  const out: string[] = [];
  let depth = 0;
  let current = "";
  for (const ch of value) {
    if (ch === "(") depth++;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    if (/\s/.test(ch) && depth === 0) {
      if (current) out.push(current);
      current = "";
    } else current += ch;
  }
  if (current) out.push(current);
  return out;
}

/**
 * The outer layers of a `box-shadow` (`rgba(0, 0, 0, 0.5) 0px 1px 2px 0px,
 * …` as computed, or as a token writes it; the color may come first or
 * last), in paint order. Inset layers are left out; `none` is []. Null when
 * it is not a list the grid can draw: empty, or a layer without two to four
 * px lengths and one color (another unit, `currentColor`, a word that is
 * neither).
 */
export function parseBoxShadow(
  value: string | undefined | null,
  color: (css: string) => Rgba | null = resolveCssColor,
): GridShadow[] | null {
  const v = value?.trim();
  if (!v) return null;
  if (v === "none") return [];
  const out: GridShadow[] = [];
  for (const layer of splitCssList(v)) {
    const lengths: number[] = [];
    let rgba: Rgba | null = null;
    let inset = false;
    for (const token of splitTokens(layer)) {
      if (token.toLowerCase() === "inset") inset = true;
      else if (/^-?[\d.]+(px)?$/i.test(token)) lengths.push(Number.parseFloat(token));
      else {
        // A second color, or a token that is not one.
        if (rgba) return null;
        rgba = color(token);
        if (!rgba) return null;
      }
    }
    if (lengths.length < 2 || lengths.length > 4 || !rgba) return null;
    if (inset) continue;
    out.push({
      x: lengths[0],
      y: lengths[1],
      blur: lengths[2] ?? 0,
      spread: lengths[3] ?? 0,
      color: toHex(rgba),
      opacity: Math.round(rgba[3] * 1000) / 1000,
    });
  }
  return out;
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

/** `theme.terminal` of the snapshot. Every color is opaque `#rrggbb`; a key
 *  is absent when the theme does not set it (or sets no color). */
export interface TerminalAppearance {
  fontSize: number;
  background?: string;
  foreground?: string;
  cursor?: string;
  /** The character under a block cursor (the palette's `cursorAccent`). */
  cursorText?: string;
  /** Composited over `background`: themes often make it translucent. */
  selectionBackground?: string;
  selectionForeground?: string;
  /** The 16 ANSI colors by index. A slot the theme leaves unset, or sets to
   *  something that is not a color, is null: the terminal keeps its default
   *  for that one only. Absent when the theme sets none of them. */
  palette?: (string | null)[];
  /** Bold text in the bright palette colors. */
  boldIsBright?: boolean;
  /** Line height as a multiple of the font's. */
  lineHeight?: number;
}

export interface TerminalAppearanceOptions {
  fontSize: number;
  /** What the terminal's background is painted on (the pane fill), for a
   *  translucent one. Black when absent. */
  base?: Rgba;
  boldIsBright?: boolean;
  lineHeight?: number;
  /** Color resolver; `resolveCssColor` by default. */
  resolve?: (css: string) => Rgba | null;
}

/**
 * A theme's terminal palette (`TerminalPalette`) in the shape the native
 * terminals take. Every color in any CSS syntax the engine knows — `#rgb`,
 * `#rrggbbaa`, `rgb()`, `hsl()`, named, … — goes out as opaque `#rrggbb`: the
 * background composited over `base`, everything drawn on it (text, cursor,
 * selection, the palette) over that background.
 */
export function terminalAppearance(
  theme: Readonly<Record<string, unknown>>,
  options: TerminalAppearanceOptions,
): TerminalAppearance {
  const resolve = options.resolve ?? resolveCssColor;
  const read = (key: string): Rgba | null => {
    const value = theme[key];
    return typeof value === "string" ? resolve(value) : null;
  };
  const opaque: Rgba = [0, 0, 0, 1];
  const base = over(options.base ?? opaque, opaque);
  const ownBackground = read("background");
  const background = ownBackground ? over(ownBackground, base) : base;
  const onBackground = (key: string): string | null => {
    const color = read(key);
    return color ? toHex(over(color, background)) : null;
  };
  const out: TerminalAppearance = { fontSize: options.fontSize };
  if (ownBackground) out.background = toHex(background);
  const fields: [keyof TerminalAppearance, string][] = [
    ["foreground", "foreground"],
    ["cursor", "cursor"],
    ["cursorText", "cursorAccent"],
    ["selectionBackground", "selectionBackground"],
    ["selectionForeground", "selectionForeground"],
  ];
  for (const [field, key] of fields) {
    const color = onBackground(key);
    if (color) (out as unknown as Record<string, string>)[field] = color;
  }
  const palette = PALETTE_KEYS.map((key) => onBackground(key));
  if (palette.some((color) => color !== null)) out.palette = palette;
  if (options.boldIsBright !== undefined) out.boldIsBright = options.boldIsBright;
  if (options.lineHeight !== undefined && Number.isFinite(options.lineHeight)) {
    out.lineHeight = options.lineHeight;
  }
  return out;
}

/** The current theme's terminal appearance (`theme.terminal` of the
 *  snapshot), with the terminals' font size, line height and bold-as-bright
 *  (`terminalFont.ts`). */
export function currentTerminalAppearance(base?: Rgba): TerminalAppearance {
  return terminalAppearance(
    { ...getCurrentTerminalPalette() },
    {
      fontSize: terminalFontSize(),
      base,
      boldIsBright: TERMINAL_BOLD_IS_BRIGHT,
      lineHeight: TERMINAL_LINE_HEIGHT,
    },
  );
}

// ---- reading the theme ----------------------------------------------------------

const PANE_EASE: CubicBezier = [0.32, 0.72, 0, 1];
const EASE_OUT: CubicBezier = [0, 0, 0.58, 1];

/** `styles.css`'s pane motion tokens, for when they cannot be read. */
export const FALLBACK_MOTION: GridMotion = {
  move: { durationMs: 240, easing: PANE_EASE },
  zoom: { durationMs: 320, easing: PANE_EASE },
  dragReflow: { durationMs: 200, easing: PANE_EASE },
  dragShrink: { durationMs: 240, easing: PANE_EASE, scale: 0.965 },
  enter: { durationMs: 280, easing: PANE_EASE, opacity: 0, scale: 0.96 },
  maximizeSiblings: {
    scale: 0.97,
    out: { durationMs: 140, easing: EASE_OUT },
    in: { durationMs: 220, easing: EASE_OUT, delayMs: 100 },
  },
  border: { durationMs: 180, easing: EASE_OUT },
  shadow: { durationMs: 240, easing: [0.25, 0.1, 0.25, 1] },
  dim: { durationMs: 180, easing: EASE_OUT },
  controls: { durationMs: 150, easing: EASE_OUT },
  overlay: { durationMs: 150, easing: EASE_OUT },
};

/** raum-default-dark, for when the CSS cannot be read. */
export const FALLBACK_THEME: GridTheme = {
  canvas: "#070709",
  pane: "#141418",
  border: "#222224",
  borderFocused: "#414143",
  headerText: "#fafafa",
  headerTextMuted: "#a9a9ab",
  tabActive: "#39393c",
  tabHover: "#303033",
  tabIdle: "#222226",
  accent: "#38bdf8",
  projectAccent: "#7dd3fc",
  danger: "#ff6467",
  stateWaiting: "#eab308",
  stateCompleted: "#22c55e",
  radius: 12,
  headerHeight: 33,
  headerDimOpacity: 0.6,
  chromeFontFamily: "JetBrains Mono",
  chromeFontSize: 11,
  terminal: { fontSize: 13 },
  bodyDimOpacity: 0.6,
  headerControlsOpacity: 0.45,
  bodyInset: 1,
  paneShadow: "none",
  paneShadowFocused: "none",
  paneShadowLift: "0px 4px 10px 0px rgba(0, 0, 0, 0.4), 0px 28px 56px -18px rgba(0, 0, 0, 0.7)",
  headerReviewLink: "#19191d",
  headerReviewLinkHover: "#212125",
  motion: FALLBACK_MOTION,
};

const BLACK: Rgba = [0, 0, 0, 1];

function px(value: string | undefined, fallback: number): number {
  const n = Number.parseFloat(value ?? "");
  return Number.isFinite(n) ? n : fallback;
}

/** `--pane-gap` in CSS pixels. */
export function readGap(root: HTMLElement): number {
  return px(getComputedStyle(root).getPropertyValue(GRID_TOKENS.gap), 6);
}

/** What `readGridStyle` takes from the tokens: everything but the colors. */
export interface GridStyle {
  motion: GridMotion;
  /** CSS `box-shadow` lists (`formatBoxShadow`). */
  paneShadow: string;
  paneShadowFocused: string;
  paneShadowLift: string;
  headerDimOpacity: number;
  bodyDimOpacity: number;
  headerControlsOpacity: number;
  /** The frame's top edge to the body's: its border plus the header strip. */
  headerHeight: number;
  /** The frame's left, right and bottom edge to the body's: its border plus
   *  the body's inset. */
  bodyInset: number;
  chromeFontSize: number;
}

function prefersReducedMotion(): boolean {
  try {
    return window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
  } catch {
    return false;
  }
}

/**
 * Motion, elevation, dimming and metrics of the panes, from their tokens
 * (`GRID_TOKENS`) as `read` gives them — by default as the document root
 * inherits them, a theme's overrides included. A token that is missing or
 * unreadable takes `FALLBACK_THEME`'s value (`FALLBACK_MOTION`'s for motion).
 * Under `prefers-reduced-motion` the motion is empty, as the web's is.
 */
export function readGridStyle(read: TokenReader = tokenReader()): GridStyle {
  const T = GRID_TOKENS;
  const F = FALLBACK_THEME;
  const opacity = (token: string, fallback: number): number => {
    const n = Number.parseFloat(read(token));
    return Number.isFinite(n) ? Math.min(1, Math.max(0, n)) : fallback;
  };
  const shadows = (token: string, fallback: string): string => {
    const layers = parseBoxShadow(read(token));
    return layers ? formatBoxShadow(layers) : fallback;
  };
  const border = px(read(T.borderWidth), 1);
  const length = (token: string, fallback: number): number => {
    const n = Number.parseFloat(read(token));
    return Number.isFinite(n) ? n + border : fallback;
  };
  return {
    motion: prefersReducedMotion() ? {} : readGridMotion(read),
    paneShadow: shadows(T.shadow, F.paneShadow),
    paneShadowFocused: shadows(T.shadowFocus, F.paneShadowFocused),
    paneShadowLift: shadows(T.shadowLift, F.paneShadowLift),
    headerDimOpacity: opacity(T.headerDimOpacity, F.headerDimOpacity),
    bodyDimOpacity: opacity(T.bodyDimOpacity, F.bodyDimOpacity),
    headerControlsOpacity: opacity(T.controlsOpacity, F.headerControlsOpacity),
    headerHeight: length(T.headerHeight, F.headerHeight),
    bodyInset: length(T.bodyInset, F.bodyInset),
    chromeFontSize: px(read(T.tabFontSize), F.chromeFontSize),
  };
}

/**
 * Resolves CSS custom properties to colors, `color-mix()` included, by
 * letting the engine compute them on a probe element. Null for a token that
 * is missing or not a color: the engine then leaves the probe the color it
 * inherits (`var()` of it is invalid at computed-value time), so the probe is
 * read under two different inherited colors, and a color that follows them
 * is not the token's.
 */
function colorReader(): { read: (token: string) => Rgba | null; done: () => void } {
  const holder = document.createElement("span");
  holder.setAttribute("aria-hidden", "true");
  holder.style.cssText = "position:absolute;visibility:hidden;pointer-events:none;width:0;height:0";
  const probe = document.createElement("span");
  holder.appendChild(probe);
  document.body.appendChild(holder);
  const computedUnder = (inherited: string): string => {
    holder.style.color = inherited;
    return getComputedStyle(probe).color;
  };
  return {
    read: (token) => {
      probe.style.color = "";
      probe.style.color = token.startsWith("--") ? `var(${token})` : token;
      const computed = computedUnder("rgb(0, 0, 0)");
      if (!computed || computed !== computedUnder("rgb(255, 255, 255)")) return null;
      // Computed colors can stay in their own space (`lab()`, `oklch()`):
      // `resolveCssColor` lets the engine take those to sRGB.
      return resolveCssColor(computed);
    },
    done: () => holder.remove(),
  };
}

/**
 * The theme of contracts 1 and 6, read from the live CSS: the color custom
 * properties the panes are painted with (the app canvas, the frame's edge,
 * the tab chips, the state colors) and the grid's own tokens (`GRID_TOKENS`,
 * `readGridStyle`), as the grid root inherits them. Translucent colors are
 * composited over what they sit on, so every color goes out opaque.
 *
 * dev's pane design (`--app-canvas`, "windows floating over the app"): the
 * grid root paints nothing, so the canvas is `--app-canvas`; a pane is one
 * sheet of `--terminal-bg` — header included, no line under it, no gradient —
 * edged by `--pane-border` over the canvas, flat (no shadow but in flight);
 * focus is a stronger edge (`--pane-border-focus`) and dimmed neighbours,
 * not an inverted header.
 */
export function readGridTheme(root: HTMLElement): GridTheme {
  const reader = colorReader();
  try {
    const read = tokenReader(root);
    const pick = (token: string, fallback: string): Rgba =>
      reader.read(token) ?? parseCssColor(fallback) ?? BLACK;
    const solid = (color: Rgba, base: Rgba): Rgba => over(color, over(base, BLACK));
    const style = readGridStyle(read);

    const background = solid(pick("--background", "#141418"), BLACK);
    const foreground = solid(pick("--foreground", "#fafafa"), background);
    const selected = pick("--selected", "rgb(250 250 250 / 0.16)");
    const hover = pick("--hover", "rgb(250 250 250 / 0.06)");
    const active = pick("--active", "rgb(250 250 250 / 0.12)");
    // The shell's one colour; the grid root itself is transparent over it.
    const canvas = solid(pick("--app-canvas", FALLBACK_THEME.canvas), background);
    // The pane's sheet lies on the canvas (the grid root paints nothing), so
    // a translucent terminal background shows the canvas through it.
    const pane = solid(pick("--terminal-bg", "#141418"), canvas);
    // The frame's 1 px edge: its own fill is transparent, so it lies on the
    // canvas.
    const border = solid(pick("--pane-border", "rgb(250 250 250 / 0.11)"), canvas);
    const borderFocused = solid(pick("--pane-border-focus", "rgb(250 250 250 / 0.24)"), canvas);
    const accentChannels = read(GRID_TOKENS.accent)
      .split(/[\s,]+/)
      .map((n) => Number.parseFloat(n));
    const accent: Rgba =
      accentChannels.length === 3 && accentChannels.every((n) => Number.isFinite(n))
        ? [accentChannels[0], accentChannels[1], accentChannels[2], 1]
        : [56, 189, 248, 1];
    // The header paints the pane's own fill.
    const onHeader = (token: string, fallback: string): string =>
      toHex(solid(pick(token, fallback), pane));

    const family = getComputedStyle(document.body).fontFamily.split(",")[0]?.trim() ?? "";

    return {
      canvas: toHex(canvas),
      pane: toHex(pane),
      border: toHex(border),
      borderFocused: toHex(borderFocused),
      headerText: toHex(solid(foreground, pane)),
      headerTextMuted: onHeader("--foreground-subtle", "rgb(250 250 250 / 0.65)"),
      // Tab chips lie on the pane's sheet.
      tabActive: toHex(over(selected, pane)),
      tabHover: toHex(over(active, pane)),
      tabIdle: toHex(over(hover, pane)),
      accent: toHex(accent),
      // Resolved by the engine, so any color syntax a project color uses
      // works (`hsl()`, a named color); one that is not a color takes
      // `--foreground`, the CSS's own fallback.
      projectAccent: toHex(solid(reader.read("--project-accent") ?? foreground, background)),
      danger: onHeader("--destructive", "#ff6467"),
      stateWaiting: onHeader("--warning", "#eab308"),
      stateCompleted: onHeader("--success", "#22c55e"),
      radius: px(read(GRID_TOKENS.radius), FALLBACK_THEME.radius),
      headerHeight: Math.round(style.headerHeight * 100) / 100,
      headerDimOpacity: style.headerDimOpacity,
      chromeFontFamily: family.replace(/^["']|["']$/g, "") || FALLBACK_THEME.chromeFontFamily,
      chromeFontSize: style.chromeFontSize,
      terminal: currentTerminalAppearance(pane),
      bodyDimOpacity: style.bodyDimOpacity,
      headerControlsOpacity: style.headerControlsOpacity,
      bodyInset: Math.round(style.bodyInset * 100) / 100,
      paneShadow: style.paneShadow,
      paneShadowFocused: style.paneShadowFocused,
      paneShadowLift: style.paneShadowLift,
      headerReviewLink: toHex(
        solid(pick(GRID_TOKENS.reviewLinkHeader, FALLBACK_THEME.headerReviewLink), pane),
      ),
      headerReviewLinkHover: toHex(
        solid(pick(GRID_TOKENS.reviewLinkHeaderHover, FALLBACK_THEME.headerReviewLinkHover), pane),
      ),
      motion: style.motion,
    };
  } catch {
    const reduced = prefersReducedMotion();
    return {
      ...FALLBACK_THEME,
      terminal: currentTerminalAppearance(),
      motion: reduced ? {} : FALLBACK_MOTION,
    };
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

// ---- keys -----------------------------------------------------------------------

export interface NativeKeyEvent {
  key?: string;
  code?: string;
  meta?: boolean;
  shift?: boolean;
  alt?: boolean;
  ctrl?: boolean;
}

/** The `keydown`s `replayNativeKey` dispatched (`isReplayedNativeKey`). */
const replayedNativeKeys = new WeakSet<Event>();

/** Replay a shortcut the native grid handed back (a `key` event) as a
 *  `keydown` on `window`, where the keymap listens. */
export function replayNativeKey(event: NativeKeyEvent): void {
  const replay = new KeyboardEvent("keydown", {
    key: event.key ?? "",
    code: event.code ?? "",
    metaKey: event.meta === true,
    shiftKey: event.shift === true,
    altKey: event.alt === true,
    ctrlKey: event.ctrl === true,
    bubbles: true,
    cancelable: true,
  });
  replayedNativeKeys.add(replay);
  window.dispatchEvent(replay);
}

/**
 * Whether `event` is a shortcut a native terminal handed back
 * (`replayNativeKey`): pressed while the focused pane's native terminal had
 * the keyboard, so it belongs to that pane even though no web element has
 * focus. True for those events only — not for any other `keydown` aimed at
 * `window`.
 */
export function isReplayedNativeKey(event: Event | null | undefined): boolean {
  return !!event && replayedNativeKeys.has(event);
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

/**
 * `[r, g, b, a]` (0–1) of a computed CSS color, or null when unreadable. The
 * engine resolves it (`resolveCssColor`, cached), so a backdrop in `oklab()`
 * or `lab()` keeps its hue instead of turning into a black veil.
 */
export function paintColor(value: string): [number, number, number, number] | null {
  const color = resolveCssColor(value);
  return color ? [color[0] / 255, color[1] / 255, color[2] / 255, color[3]] : null;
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
  /** `[x, y, w, h, topLeft, topRight, bottomRight, bottomLeft, id, ...]` —
   *  opaque web elements over the grid: cut out, with the corner radii they
   *  paint (0 for a corner the grid's edge cuts off), so a rounded menu or
   *  toast shows its own corners instead of the empty canvas around them.
   *  `id` is the element's, the same from scan to scan (`overlayId`): one
   *  that comes or goes is an overlay opening or closing, and the grid fades
   *  its terminals out of its place or back in (`motion.overlay`). */
  holes: number[];
  /** `[x, y, w, h, r, g, b, a, fades, ...]` — translucent ones: tinted
   *  natively. `fades` is 1 for one the web fades in and out (`fadingVeils`):
   *  its tint fades with it, any other comes and goes at once. */
  veils: number[];
  /** Something over the grid is still fading in or out (a finite animation
   *  or transition is running on it), so what it covers is about to change
   *  with no DOM mutation to say so: scan again soon. */
  settling?: boolean;
}

/** Whether `el` runs a finite animation or transition right now (an
 *  entrance fade, not a breathing loop). */
function isSettling(el: Element): boolean {
  if (typeof el.getAnimations !== "function") return false;
  try {
    return el.getAnimations().some((animation) => {
      if (animation.playState !== "running") return false;
      const end = animation.effect?.getComputedTiming().endTime;
      return typeof end === "number" && Number.isFinite(end);
    });
  } catch {
    return false;
  }
}

/** One corner's radius as CSS gives it (`12px`, `50%`, `12px 8px`), in
 *  pixels of a box `width` × `height`: the smaller of an elliptical
 *  corner's two radii. */
function cornerRadius(value: string, width: number, height: number): number {
  const [horizontal = "0", vertical = horizontal] = value.trim().split(/\s+/);
  const length = (part: string, of: number) =>
    part.endsWith("%") ? (Number.parseFloat(part) / 100) * of : Number.parseFloat(part);
  const radius = Math.min(length(horizontal, width), length(vertical, height));
  return Number.isFinite(radius) && radius > 0 ? radius : 0;
}

/**
 * The radii `el` rounds its corners with on screen, `[topLeft, topRight,
 * bottomRight, bottomLeft]` for its box `rect` (transforms included): radii
 * that would overlap shrink as CSS shrinks them (`rounded-full`), and an
 * elliptical corner counts as a circle of its smaller radius, so a cut-out is
 * never rounder than what it shows.
 */
export function cornerRadii(
  el: Element,
  style: CSSStyleDeclaration,
  rect: { width: number; height: number },
): [number, number, number, number] {
  // A scaled element (a toast stacked behind another) rounds by its scaled
  // radius; the computed style gives the unscaled one.
  const layoutWidth = el instanceof HTMLElement ? el.offsetWidth : 0;
  const scale = layoutWidth > 0 ? rect.width / layoutWidth : 1;
  const width = rect.width / scale;
  const height = rect.height / scale;
  const radii = [
    style.borderTopLeftRadius,
    style.borderTopRightRadius,
    style.borderBottomRightRadius,
    style.borderBottomLeftRadius,
  ].map((value) => cornerRadius(value ?? "", width, height));
  const [topLeft, topRight, bottomRight, bottomLeft] = radii;
  let fit = 1;
  for (const [sum, side] of [
    [topLeft + topRight, width],
    [bottomLeft + bottomRight, width],
    [topLeft + bottomLeft, height],
    [topRight + bottomRight, height],
  ]) {
    if (sum > side) fit = Math.min(fit, side / sum);
  }
  return radii.map((radius) => Math.floor(radius * fit * scale)) as [
    number,
    number,
    number,
    number,
  ];
}

/**
 * An overlay on its way out: Kobalte's popovers, menus, tooltips and dialogs
 * mark their content `data-closed` while they animate out, sonner marks a
 * toast `data-removed`. Its cut-out goes at once, so the grid fades its
 * terminals back in while the overlay fades out, instead of the overlay
 * fading into the empty canvas behind the cut-out. Only floating content
 * counts: a closed accordion or a trigger is `data-closed` too.
 */
export const CLOSING_OVERLAY = [
  '[data-removed="true"]',
  "[data-popper-positioner] > [data-closed]",
  '[role="dialog"][data-closed]',
  '[role="alertdialog"][data-closed]',
].join(", ");

/**
 * A Kobalte popover, menu or tooltip that is open or opening. Its entrance
 * starts at opacity 0, and its cut-out starts with it: the grid fades its
 * terminals out of the cut-out on the same clock (`--overlay-fade`), so a
 * cut-out that waited for the overlay to show would leave it under the
 * terminals for its first frames.
 */
const OPENING_OVERLAY = "[data-popper-positioner] > :not([data-closed])";

/**
 * Veils the web fades in and out (a dialog's backdrop with an entrance and an
 * exit animation), once seen fading. The grid fades their tint on the same
 * clock (`--overlay-fade`): such a veil counts from the first frame of its
 * entrance and is gone with the first of its exit, where Kobalte marks it
 * (`data-expanded`, `data-closed`). A tint that waited for the backdrop to
 * finish would keep the panes dimmed on a canvas that is already clearing,
 * then drop in one step.
 */
const fadingVeils = new WeakSet<Element>();

let nextOverlayId = 1;
const overlayIds = new WeakMap<Element, number>();

/** `el`'s overlay id: the same for as long as it lives. */
function overlayId(el: Element): number {
  let id = overlayIds.get(el);
  if (id === undefined) {
    id = nextOverlayId++;
    overlayIds.set(el, id);
  }
  return id;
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
 * Found by hit-testing points spaced across the grid and the center of each
 * tooltip's overlap with it. Opaque window dialogs also contribute their
 * bounds when a nested menu makes the dialog unavailable to hit-testing.
 * Surface frames, pane overlay frames and each
 * pane's empty terminal place are part of the grid's structure and should
 * leave the native grid visible. A point counts
 * as covered only when the element there, or an ancestor short of that
 * structure, actually paints:
 *
 *   - inside a pane body the structure ends at the pane's terminal place
 *     (`[data-terminal-host]`, a sibling of the pane's overlays): it, and
 *     every wrapper around it, is content (a web body shows through the
 *     grid's transparent body), while a find bar, menu, banner or cover next
 *     to it is an overlay. A body without one ends at its first child;
 *   - anywhere else inside the grid root it ends at the root;
 *   - outside the root (portaled menus, dialogs, toasts) it ends at the first
 *     ancestor that contains the root.
 *
 * The outermost opaque box on that chain becomes a cut-out (exact edges and
 * rounded corners for menus, dialogs and toasts) unless it is closing
 * (`CLOSING_OVERLAY`); a chain that only paints a translucent color, like a
 * dialog's dim backdrop, becomes a veil so the terminal stays visible under
 * it, for as long as the backdrop is not fading out (`fadingVeils`).
 *
 * A chain that is fading (an entrance like the "waking" cover's) is judged by
 * its opacity right now; `settling` tells the caller to look again once it
 * has moved on. A popover, menu or tooltip fading in (`OPENING_OVERLAY`) is
 * cut out from its first frame.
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
      return body.querySelector("[data-terminal-host]") ?? body.firstElementChild ?? body;
    }
    return root;
  };
  interface Verdict {
    solid: Element | null;
    veil: { el: Element; color: [number, number, number, number] } | null;
    settling: boolean;
  }
  const verdicts = new Map<Element, Verdict>();
  const solids = new Set<Element>();
  const veils = new Map<Element, [number, number, number, number]>();

  const probe = (x: number, y: number): void => {
    const hit = document.elementFromPoint(x, y);
    if (!hit) return;
    let verdict = verdicts.get(hit);
    if (!verdict) {
      verdict = { solid: null, veil: null, settling: false };
      const base = baseOf(hit);
      // Inside a pane body, what lies under the terminal place is content.
      // The grid root holds everything inside it — its own overlays (the
      // review picker, the review chips) included — so there only the root
      // itself and what contains it are structure.
      const content = base !== root && base.contains(hit);
      if (hit !== base && !hit.contains(base) && !content) {
        let opacity = 1;
        const chain: Element[] = [];
        let e: Element | null = hit;
        for (; e && !e.contains(base); e = e.parentElement) {
          chain.push(e);
          const style = styleOf(e);
          opacity *= Number(style.opacity) || 0;
          // A `visibility: hidden` element paints nothing itself, but a child
          // can still show (`visibility: visible` inside it). The hit itself
          // is always visible: hit testing skips hidden elements.
          if (style.visibility !== "visible") continue;
          const paint = paintOf(e, style);
          if (paint?.opaque || (e === hit && hasOwnText(e))) verdict.solid = e;
          else if (paint?.tint) verdict.veil = { el: e, color: paint.tint };
        }
        // The structure above still fades what it holds — the siblings of a
        // maximized pane go to opacity 0 (and stay hit-testable), a pane
        // entering fades in — so count its opacity, not its paint.
        for (; e && e !== document.documentElement; e = e.parentElement) {
          chain.push(e);
          opacity *= Number(styleOf(e).opacity) || 0;
        }
        // A translucent layer above an opaque one hides nothing extra.
        if (verdict.solid) verdict.veil = null;
        const settling = opacity < 0.999 && chain.some(isSettling);
        const veil = verdict.veil?.el;
        if (veil && settling) fadingVeils.add(veil);
        const closing = settling && !!veil?.matches("[data-closed]");
        const opening =
          settling &&
          (verdict.solid
            ? verdict.solid.matches(OPENING_OVERLAY)
            : !!veil?.matches("[data-expanded]"));
        if (closing || (opacity < 0.05 && !opening)) {
          verdict = { solid: null, veil: null, settling };
        } else verdict.settling = settling;
      }
      verdicts.set(hit, verdict);
    }
    if (verdict.solid) solids.add(verdict.solid);
    if (verdict.veil) veils.set(verdict.veil.el, verdict.veil.color);
    if (verdict.settling) result.settling = true;
  };

  const xs: number[] = [];
  const ys: number[] = [];
  for (let x = area.left + 2; x < area.right - 1; x += SCAN_STEP) xs.push(x);
  for (let y = area.top + 2; y < area.bottom - 1; y += SCAN_STEP) ys.push(y);
  xs.push(area.right - 2);
  ys.push(area.bottom - 2);
  for (const y of ys) for (const x of xs) probe(x, y);

  const intersection = (el: Element) => {
    const r = el.getBoundingClientRect();
    const left = Math.max(r.left, area.left);
    const top = Math.max(r.top, area.top);
    const width = Math.min(r.right, area.right) - left;
    const height = Math.min(r.bottom, area.bottom) - top;
    return width >= 1 && height >= 1 ? { left, top, width, height } : null;
  };
  // A tooltip can fit between sample rows or just peek in from the sidebar.
  // Probe inside its overlap so the usual visibility and paint checks apply.
  for (const tooltip of document.querySelectorAll('[data-slot="tooltip-content"]')) {
    const rect = intersection(tooltip);
    if (rect) probe(rect.left + rect.width / 2, rect.top + rect.height / 2);
  }

  // Kobalte sets the parent dialog's pointer-events to none while a modal
  // menu is open. The dialog still paints and needs its own cutout; otherwise
  // the native backdrop tints it and can cover everything outside the menu.
  for (const dialog of document.querySelectorAll('[role="dialog"], [role="alertdialog"]')) {
    if (root.contains(dialog) || solids.has(dialog) || !intersection(dialog)) continue;
    const style = styleOf(dialog);
    if (
      style.pointerEvents !== "none" ||
      style.visibility !== "visible" ||
      !paintOf(dialog, style)?.opaque
    ) {
      continue;
    }

    let opacity = 1;
    const chain: Element[] = [];
    for (
      let el: Element | null = dialog;
      el && el !== document.documentElement;
      el = el.parentElement
    ) {
      chain.push(el);
      opacity *= Number(styleOf(el).opacity) || 0;
    }
    if (opacity < 0.999 && chain.some(isSettling)) result.settling = true;
    if (opacity >= 0.05) solids.add(dialog);
  }

  const clip = (el: Element): [number, number, number, number] | null => {
    const rect = intersection(el);
    if (!rect) return null;
    return [
      Math.floor(rect.left - area.left),
      Math.floor(rect.top - area.top),
      Math.ceil(rect.width) + 1,
      Math.ceil(rect.height) + 1,
    ];
  };
  for (const el of solids) {
    if (el.matches(CLOSING_OVERLAY)) continue;
    const rect = clip(el);
    if (!rect) continue;
    // A corner the scan area cuts off is not the element's own: square.
    const box = el.getBoundingClientRect();
    const top = box.top >= area.top;
    const bottom = box.bottom <= area.bottom;
    const left = box.left >= area.left;
    const right = box.right <= area.right;
    const [topLeft, topRight, bottomRight, bottomLeft] = cornerRadii(el, styleOf(el), box);
    result.holes.push(
      ...rect,
      top && left ? topLeft : 0,
      top && right ? topRight : 0,
      bottom && right ? bottomRight : 0,
      bottom && left ? bottomLeft : 0,
      overlayId(el),
    );
  }
  for (const [el, color] of veils) {
    const rect = clip(el);
    if (rect) result.veils.push(...rect, ...color, fadingVeils.has(el) ? 1 : 0);
  }
  return result;
}

// ---- the native library, and state shared with the surfaces ---------------------

/** The native library as the web knows it (`native_grid_status`, contract
 *  9). */
export type NativeLibraryStatus =
  | { state: "loaded" }
  /** The backend loaded no library; `reason` (one sentence) says why. A
   *  snapshot refused as `unavailable:` says the same. */
  | { state: "missing"; reason: string }
  /** The web could not ask: the call failed, or got no answer in time. */
  | { state: "unchecked"; reason: string };

/** How long the web waits for `native_grid_status` before it says it could
 *  not check. The backend answers it synchronously. */
const LIBRARY_STATUS_TIMEOUT_MS = 5_000;

const [libraryStatus, setLibraryStatus] = createSignal<NativeLibraryStatus | null>(null);
let statusAsked = false;

/**
 * Ask the backend, once, whether the native library loaded
 * (`native_grid_status`). The library is required: without it the app shows
 * its error screen instead of the grid (`app.tsx`). Once it has loaded, the
 * grid's events are listened to. A call that fails, or does not answer within
 * `LIBRARY_STATUS_TIMEOUT_MS`, is `unchecked`; a late answer still counts.
 */
export function loadNativeLibraryStatus(): void {
  if (statusAsked) return;
  statusAsked = true;
  const timer = setTimeout(() => {
    if (libraryStatus() === null) {
      setLibraryStatus({ state: "unchecked", reason: "raum's backend did not answer." });
    }
  }, LIBRARY_STATUS_TIMEOUT_MS);
  void Promise.resolve()
    .then(() => invoke<{ loaded?: boolean; reason?: string | null } | null>("native_grid_status"))
    .then((status) => {
      clearTimeout(timer);
      if (status?.loaded === true) {
        listenForEvents();
        setLibraryStatus({ state: "loaded" });
        return;
      }
      setLibraryStatus({
        state: "missing",
        reason: status?.reason || "The native terminal library did not report its state.",
      });
    })
    .catch((error: unknown) => {
      clearTimeout(timer);
      setLibraryStatus({
        state: "unchecked",
        reason: error instanceof Error ? error.message : String(error),
      });
    });
}

/** The native library's status (`loadNativeLibraryStatus`); null until the
 *  backend answered. */
export const nativeLibraryStatus: Accessor<NativeLibraryStatus | null> = libraryStatus;

const [gridActive, setGridActive] = createSignal(false);

/** True while the native grid draws the panes (it has applied a snapshot). */
export const nativeGridActive: Accessor<boolean> = gridActive;

const sameSet = (a: ReadonlySet<string>, b: ReadonlySet<string>): boolean =>
  a.size === b.size && [...a].every((id) => b.has(id));

/** Sessions the latest applied snapshot draws natively. */
const [nativeSessions, setNativeSessions] = createSignal<ReadonlySet<string>>(new Set(), {
  equals: sameSet,
});

/** Whether the native grid draws `sessionId` right now — an agent or a shell
 *  session alike — true only once the backend has routed the session's output
 *  to it. */
export function isNativeBodySession(sessionId: string | null | undefined): boolean {
  return !!sessionId && nativeSessions().has(sessionId);
}

/** Sessions whose pane is parked (`surfaces.tsx`): their tabs go out with
 *  `nativeBody: false`, so the grid destroys their terminals and the backend
 *  stops routing their output to it. */
const [parkedSessions, setParkedSessions] = createSignal<ReadonlySet<string>>(new Set(), {
  equals: sameSet,
});

/** Mark `sessionId` parked (its pane is hidden long enough) or shown again. */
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
  // Contracts 4, 5 and 7. Fields are checked before use: they come from
  // native code.
  | ({ type: "context-menu" } & NativeContextMenuEvent)
  | ({ type: "search-result" } & NativeTerminalEvent)
  | ({ type: "scroll-state" } & NativeTerminalEvent)
  | ({ type: "terminal-surface" } & NativeTerminalEvent)
  | ({ type: "file-drop" } & NativeFileDropEvent)
  | ({ type: "input" } & NativeInputEvent)
  | { type: "output-activity"; sessionId?: unknown }
  | ({ type: "pane-drop" } & PaneDropEvent)
  | { type: "tab-move"; tab?: unknown; fromPane?: unknown; toPane?: unknown; toIndex?: unknown }
  | ({ type: "tab-detach" } & TabDetachEvent)
  | { type: "tab-rename"; pane?: unknown; tab?: unknown; label?: unknown }
  | ({ type: "drag-hover" } & DragHoverEvent)
  | { type: "drag-end"; committed?: unknown }
  | { type: "pane-review"; pane?: unknown; tab?: unknown }
  | { type: "pane-reference"; pane?: unknown; tab?: unknown }
  | {
      type: "command-press";
      pane?: unknown;
      tab?: unknown;
      index?: unknown;
      menu?: unknown;
      x?: unknown;
      y?: unknown;
    }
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
 * Finish a pane drag: an edge of another pane moves the pane next to it
 * (`movePaneToEdge`), an edge of the grid wraps the layout with it
 * (`movePaneToRootEdge`). Both record undo history. A drop on the pane
 * itself changes nothing.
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
 * exactly the tree the drag previewed (`paneDnD.ts` `previewLayout`). It
 * records no undo history (undoing would drop the new pane from the tree
 * while its session runs on).
 *
 * A single-tab pane has nothing to detach and drops as a whole.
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

// ---- native terminals (contract 7) ----------------------------------------------

/** A `search-result`, `scroll-state` or `terminal-surface` event. A
 *  `search-result` names the query of the search it describes (contract 9). */
export interface NativeTerminalEvent {
  sessionId?: unknown;
  query?: unknown;
  total?: unknown;
  index?: unknown;
  scrolledUp?: unknown;
  /** `terminal-surface`: `failed` or `ready`. */
  state?: unknown;
  attempt?: unknown;
  retryInMs?: unknown;
  reason?: unknown;
  detail?: unknown;
}

/** The grid could not build a session's terminal (contract 9,
 *  `terminal-surface`): the pane is blank while it retries. */
export interface NativeSurfaceFailure {
  /** Failed attempts so far, 1 for the first. */
  attempt: number;
  /** When it tries again; null when the grid did not say. */
  retryInMs: number | null;
  /** `display-asleep`: no display was active (Ghostty builds no surface
   *  then); every refused terminal retries once one wakes or the screens
   *  change. */
  reason: "display-asleep" | "out-of-memory" | "unknown";
  /** Ghostty's error name, if known. */
  detail: string | null;
}

/** A `context-menu` event: `area` `body` (with `hasSelection` and `link`) or
 *  `header`. */
export interface NativeContextMenuEvent {
  pane?: unknown;
  tab?: unknown;
  x?: unknown;
  y?: unknown;
  area?: unknown;
  hasSelection?: unknown;
  link?: unknown;
}

/** A `file-drop` event: files dropped on a pane (contract 7). */
export interface NativeFileDropEvent {
  pane?: unknown;
  tab?: unknown;
  paths?: unknown;
}

/** The latest `search-result` of one native terminal. */
export interface NativeSearchResult {
  /** Matches in the terminal (scrollback and screen). */
  total: number;
  /** The selected match, 0-based; -1 when none is selected (no match). */
  index: number;
  /** The query of the search it answers. */
  query: string;
  /** Set when a dock jump (`landOnNativeMatch`) ran that search, not the
   *  pane's find bar: that jump's id, a new one per jump. An open find bar
   *  takes a jump's query over (`pane-find-overlay.tsx`). */
  jump?: number;
}

/** `native_grid_search`'s direction: 0 starts a new search at the newest
 *  match, 1 goes to the next (older) match, -1 to the previous (newer) one. */
export type NativeSearchDirection = 0 | 1 | -1;

/** What `native_grid_perform` can run on one terminal. */
export type NativeTerminalAction =
  | "copy"
  | "paste"
  | "select-all"
  | "clear"
  | "scroll-to-bottom"
  | "scroll-to-top"
  // Move the keyboard: to the session's terminal, or from any grid terminal
  // back to the webview (shell-native's find box and menu).
  | "focus"
  | "blur"
  // Start the in-place editor on the label of the tab that shows the session
  // (a `renamable` one): the grid takes the keyboard and answers the edit
  // with `tab-rename` (the tab menu's Rename…).
  | "rename"
  // The session's reference was copied: a tip ("Session link", clipboard
  // icon) flashes under the link button of the pane showing it (no toast).
  | "reference-copied";

// One entry per session, so a pane reading its own tracks only its own.
const [searchResults, setSearchResults] = createStore<
  Record<string, NativeSearchResult | undefined>
>({});
const [scrolledUp, setScrolledUp] = createStore<Record<string, true | undefined>>({});
const [surfaceFailures, setSurfaceFailures] = createStore<
  Record<string, NativeSurfaceFailure | undefined>
>({});

/** Sessions the snapshot last sent out draws natively. Set as it goes out
 *  (the grid answers it at once), so it already names a terminal whose
 *  first events beat the backend's reply to the snapshot. Only these
 *  sessions' terminal events are kept. */
let publishedNative: ReadonlySet<string> = new Set();

/**
 * The latest `search-result` of `sessionId`'s native terminal: how many
 * matches, and which is selected. Null before a search answered, after it was
 * cleared, and while the grid does not draw the session. Reactive, per session.
 */
export function nativeSearchResult(
  sessionId: string | null | undefined,
): NativeSearchResult | null {
  if (!sessionId) return null;
  const result = searchResults[sessionId];
  if (!result) return null;
  const out: NativeSearchResult = { total: result.total, index: result.index, query: result.query };
  if (result.jump) out.jump = result.jump;
  return out;
}

/** Whether `sessionId`'s native terminal is scrolled up from the bottom (its
 *  latest `scroll-state`). False while the grid does not draw the session.
 *  Reactive, per session. */
export function nativeScrolledUp(sessionId: string | null | undefined): boolean {
  return !!sessionId && scrolledUp[sessionId] === true;
}

/** Why `sessionId`'s terminal could not be built, while the grid retries
 *  (the latest `terminal-surface` said `failed`). Null once it was built, and
 *  while the grid does not draw the session. Reactive, per session. */
export function nativeSurfaceFailure(
  sessionId: string | null | undefined,
): NativeSurfaceFailure | null {
  if (!sessionId) return null;
  const failure = surfaceFailures[sessionId];
  return failure ? { ...failure } : null;
}

/**
 * Note the sessions a snapshot going out draws natively. A session that
 * leaves (its tab closed, its pane parked, the grid torn down) loses its
 * terminal, so what that terminal reported goes too: its search result, its
 * scroll state, a failed build, and a search jump in flight on it. The user's own search on
 * it (an open find box's) is kept for when it comes back (`parkedSearches`).
 */
function syncNativeTerminalSessions(sessions: ReadonlySet<string>): void {
  const left = [...publishedNative].filter((id) => !sessions.has(id));
  publishedNative = new Set(sessions);
  if (left.length === 0) return;
  batch(() => {
    for (const id of left) {
      const running = runningSearches.get(id);
      if (running && running.jump === 0) parkedSearches.set(id, running.query);
      const resume = resumeTimers.get(id);
      if (resume !== undefined) clearTimeout(resume);
      resumeTimers.delete(id);
      setSearchResults(id, undefined);
      setScrolledUp(id, undefined);
      setSurfaceFailures(id, undefined);
      runningSearches.delete(id);
      cancelSearchJump(id);
    }
  });
}

/** The user's search on a session whose terminal left the grid (parked):
 *  the find box stays open over the pane meanwhile, so the search runs again
 *  on the recreated terminal once the grid draws the session again and the
 *  backend had `SEARCH_JUMP_SEED_MS` to seed it. Any search the web sends the
 *  session first (a new query, a closed box's clear) replaces it. */
const parkedSearches = new Map<string, string>();
const resumeTimers = new Map<string, ReturnType<typeof setTimeout>>();

function forgetParkedSearch(sessionId: string): void {
  parkedSearches.delete(sessionId);
  const timer = resumeTimers.get(sessionId);
  if (timer !== undefined) clearTimeout(timer);
  resumeTimers.delete(sessionId);
}

function resumeParkedSearches(sessions: ReadonlySet<string>): void {
  for (const [sessionId, query] of parkedSearches) {
    if (!sessions.has(sessionId) || resumeTimers.has(sessionId)) continue;
    const timer = setTimeout(() => {
      resumeTimers.delete(sessionId);
      parkedSearches.delete(sessionId);
      if (publishedNative.has(sessionId)) sendSearch(sessionId, query, 0);
    }, SEARCH_JUMP_SEED_MS);
    resumeTimers.set(sessionId, timer);
  }
}

const isCount = (value: unknown): value is number =>
  typeof value === "number" && Number.isInteger(value) && value >= 0;

/**
 * Keep what a native terminal reported (`search-result`, `scroll-state`,
 * `terminal-surface`) for its pane. Ignored for a session the last snapshot does not draw natively:
 * a late event from a terminal that is gone must not come back as state.
 */
function applyNativeTerminalEvent(type: string, event: NativeTerminalEvent): void {
  const sessionId = idOf(event.sessionId);
  if (!sessionId || !publishedNative.has(sessionId)) return;
  if (type === "search-result") {
    // Every answer names the query of the search it describes, and the
    // terminal recounts the running search while output arrives. Only the
    // answers to the search the web sent last are its state: an older
    // search's recount, or the answer to a clear (`""`), is dropped.
    const running = runningSearches.get(sessionId);
    if (!running || event.query !== running.query) return;
    const total = isCount(event.total) ? event.total : 0;
    const index =
      typeof event.index === "number" &&
      Number.isInteger(event.index) &&
      event.index >= 0 &&
      event.index < total
        ? event.index
        : -1;
    // Every key, so a store merge never keeps a stale `jump`.
    setSearchResults(sessionId, {
      total,
      index,
      query: running.query,
      jump: running.jump || undefined,
    });
    searchJumpAnswered(sessionId, total);
    return;
  }
  if (type === "scroll-state") setScrolledUp(sessionId, event.scrolledUp === true || undefined);
  if (type === "terminal-surface") {
    // Each failed attempt, and the same attempt again once Ghostty's log
    // named the cause: the latest one is the state.
    if (event.state !== "failed") {
      setSurfaceFailures(sessionId, undefined);
      return;
    }
    const retry = finiteOf(event.retryInMs);
    setSurfaceFailures(sessionId, {
      attempt: isCount(event.attempt) ? event.attempt : 1,
      retryInMs: retry !== null && retry >= 0 ? retry : null,
      reason:
        event.reason === "display-asleep" || event.reason === "out-of-memory"
          ? event.reason
          : "unknown",
      detail: typeof event.detail === "string" && event.detail !== "" ? event.detail : null,
    });
  }
}

/** A non-empty search the web sent: its query, and the id of the dock jump
 *  that sent it (0: none). */
interface SentSearch {
  query: string;
  jump: number;
}

/** The search each session's terminal runs: the last non-empty search the
 *  web sent it. Its answers carry its query and jump. */
const runningSearches = new Map<string, SentSearch>();

function sendSearch(
  sessionId: string,
  query: string,
  direction: NativeSearchDirection,
  jump = 0,
): void {
  if (query === "") {
    // A cleared search has no result; drop the old one now rather than show
    // it until the terminal answers.
    runningSearches.delete(sessionId);
    setSearchResults(sessionId, undefined);
  } else {
    runningSearches.set(sessionId, { query, jump });
  }
  void invoke("native_grid_search", { sessionId, query, direction }).catch(() => {});
}

/**
 * Search `sessionId`'s native terminal (`native_grid_search`): `query` from
 * the newest match (`direction` 0) or the next / previous match of the search
 * running (1 / -1); an empty `query` clears the search and its highlight. The
 * answer arrives as `nativeSearchResult`. A search jump running on the
 * session (`landOnNativeMatch`) stops here: this search is the user's.
 */
export function nativeGridSearch(
  sessionId: string,
  query: string,
  direction: NativeSearchDirection = 0,
): void {
  if (!sessionId) return;
  cancelSearchJump(sessionId);
  forgetParkedSearch(sessionId);
  sendSearch(sessionId, query, direction);
}

/** Run `action` on `sessionId`'s native terminal (`native_grid_perform`). */
export function nativeGridPerform(sessionId: string, action: NativeTerminalAction): void {
  if (!sessionId) return;
  void invoke("native_grid_perform", { sessionId, action }).catch(() => {});
}

/** How long a search jump's highlight stays before its search is cleared. */
export const SEARCH_JUMP_CLEAR_MS = 4_000;
/** Longest a search jump waits for its session to be drawn natively (a pane
 *  shown by a project switch, or coming back from parking). */
export const SEARCH_JUMP_WAIT_MS = 3_000;
/** Once the session is drawn natively, how long the backend gets to seed the
 *  recreated terminal with its history before it is searched. */
export const SEARCH_JUMP_SEED_MS = 300;
/** A jump whose search found nothing searches once more after this: a seed
 *  that landed after the search reset the terminal under it. */
export const SEARCH_JUMP_RETRY_MS = 600;

interface SearchJump {
  /** Its answers carry it (`NativeSearchResult.jump`). */
  id: number;
  query: string;
  timers: Set<ReturnType<typeof setTimeout>>;
  /** Waiting for the session to be drawn natively. */
  waiting: boolean;
  /** Searching; the answer decides about the retry. */
  searching: boolean;
  retried: boolean;
}

const searchJumps = new Map<string, SearchJump>();
let lastSearchJumpId = 0;

function clearJumpTimers(jump: SearchJump): void {
  for (const timer of jump.timers) clearTimeout(timer);
  jump.timers.clear();
}

/** Stop the search jump on `sessionId`, if any, leaving its search as it is. */
function cancelSearchJump(sessionId: string): void {
  const jump = searchJumps.get(sessionId);
  if (!jump) return;
  clearJumpTimers(jump);
  searchJumps.delete(sessionId);
}

/** Run `step` after `ms` unless the jump was stopped or replaced by then. */
function jumpLater(sessionId: string, jump: SearchJump, ms: number, step: () => void): void {
  const timer = setTimeout(() => {
    jump.timers.delete(timer);
    if (searchJumps.get(sessionId) === jump) step();
  }, ms);
  jump.timers.add(timer);
}

function runJumpSearch(sessionId: string, jump: SearchJump): void {
  clearJumpTimers(jump);
  jump.waiting = false;
  jump.searching = true;
  sendSearch(sessionId, jump.query, 0, jump.id);
  jumpLater(sessionId, jump, SEARCH_JUMP_CLEAR_MS, () => {
    searchJumps.delete(sessionId);
    sendSearch(sessionId, "", 0);
  });
}

/** A `search-result` for `sessionId`: a jump's first search that found
 *  nothing gets one more try. */
function searchJumpAnswered(sessionId: string, total: number): void {
  const jump = searchJumps.get(sessionId);
  if (!jump?.searching) return;
  jump.searching = false;
  if (total > 0 || jump.retried) return;
  jump.retried = true;
  clearJumpTimers(jump);
  jumpLater(sessionId, jump, SEARCH_JUMP_RETRY_MS, () => runJumpSearch(sessionId, jump));
}

/** Sessions the backend routes to the grid now (`isNativeBodySession`); a
 *  jump waiting for one of them, or a parked search, starts once the seed had
 *  its moment. */
function noteNativeSessions(sessions: ReadonlySet<string>): void {
  setNativeSessions(sessions);
  resumeParkedSearches(sessions);
  for (const [sessionId, jump] of searchJumps) {
    if (!jump.waiting || !sessions.has(sessionId)) continue;
    jump.waiting = false;
    clearJumpTimers(jump);
    jumpLater(sessionId, jump, SEARCH_JUMP_SEED_MS, () => runJumpSearch(sessionId, jump));
  }
}

/**
 * Land `sessionId`'s native terminal on a match for `query`: a native search
 * from the newest match (`native_grid_search`, direction 0), which scrolls
 * the terminal there and highlights it. Used by the dock's jump to a search
 * hit. It cannot pick out one hit among several in the pane — the dock's
 * hits come from tmux, whose lines the terminal does not number the same way —
 * so it lands on the newest.
 *
 * A session not drawn natively yet (shown by the project switch that the jump
 * made, or coming back from parking) is searched once the grid draws it and
 * the backend had `SEARCH_JUMP_SEED_MS` to seed it; after
 * `SEARCH_JUMP_WAIT_MS` without that, the jump gives up. A first search that
 * finds nothing tries once more. The highlight is cleared after
 * `SEARCH_JUMP_CLEAR_MS` (the viewport stays): the webview never sees what is
 * typed into a native terminal, so "until the user types" is not a moment it
 * can observe. Any other search on the session (`nativeGridSearch`, the find
 * bar), a new jump, or the session leaving the grid ends the jump early.
 *
 * A find bar open on the session owns its search: the jump's answer carries
 * the jump's id and its query (`nativeSearchResult`), the bar takes the query
 * over and searches it itself (`pane-find-overlay.tsx`), which ends the jump —
 * the highlight then stays until the bar changes or closes, never cleared on
 * a timer under it. A bar opened after the jump leaves it alone.
 */
export function landOnNativeMatch(sessionId: string, query: string): void {
  if (!sessionId || query === "") return;
  cancelSearchJump(sessionId);
  forgetParkedSearch(sessionId);
  lastSearchJumpId += 1;
  const jump: SearchJump = {
    id: lastSearchJumpId,
    query,
    timers: new Set(),
    waiting: false,
    searching: false,
    retried: false,
  };
  searchJumps.set(sessionId, jump);
  if (untrack(nativeSessions).has(sessionId)) {
    runJumpSearch(sessionId, jump);
    return;
  }
  jump.waiting = true;
  jumpLater(sessionId, jump, SEARCH_JUMP_WAIT_MS, () => searchJumps.delete(sessionId));
}

/** The DOM event a right-click on a native pane body becomes, dispatched on
 *  `window` with `NativePaneContextMenuDetail`. */
export const NATIVE_PANE_CONTEXT_MENU_EVENT = "raum:native-pane-context-menu";

export interface NativePaneContextMenuDetail {
  /** The layout cell id, or the native pane id for an orphan. */
  paneId: string;
  tabId: string;
  /** The tab's session, as the snapshot names it; null when it has none. */
  sessionId: string | null;
  /** Window CSS pixels from the content's top-left — `clientX` / `clientY`
   *  in the webview. */
  x: number;
  y: number;
  /** The terminal has a selection (Copy applies). */
  hasSelection: boolean;
  /** The link under the pointer (OSC 8 or a detected URL), if any. */
  link: string | null;
}

/** The tab `tabId` (else the active tab) of pane `paneId` in `snapshot`. */
function snapshotTab(
  snapshot: GridSnapshot | null,
  paneId: string,
  tabId: string | null,
): GridTab | null {
  const pane = snapshot?.panes.find((p) => p.id === paneId);
  if (!pane) return null;
  return pane.tabs.find((t) => t.id === (tabId ?? pane.activeTabId)) ?? null;
}

const finiteOf = (value: unknown): number | null =>
  typeof value === "number" && Number.isFinite(value) ? value : null;

/**
 * Route a right-click on a native pane body to that pane: dispatch
 * `NATIVE_PANE_CONTEXT_MENU_EVENT` on `window`, which the pane's
 * `TerminalPane` answers with its in-pane menu. False (nothing dispatched)
 * when the event names no pane or no point.
 */
function routeBodyContextMenu(
  event: NativeContextMenuEvent,
  snapshot: GridSnapshot | null,
): boolean {
  const paneId = idOf(event.pane);
  const x = finiteOf(event.x);
  const y = finiteOf(event.y);
  if (!paneId || x === null || y === null) return false;
  const tab = snapshotTab(snapshot, paneId, idOf(event.tab));
  const tabId = tab?.id ?? idOf(event.tab);
  if (!tabId) return false;
  const detail: NativePaneContextMenuDetail = {
    paneId: snapshot?.panes.find((pane) => pane.id === paneId)?.cellId ?? paneId,
    tabId,
    sessionId: tab?.sessionId ?? null,
    x,
    y,
    hasSelection: event.hasSelection === true,
    link: typeof event.link === "string" && event.link !== "" ? event.link : null,
  };
  window.dispatchEvent(new CustomEvent(NATIVE_PANE_CONTEXT_MENU_EVENT, { detail }));
  return true;
}

/** Whether a modal dialog is open: it owns the window, so a drop on a pane
 *  around it goes nowhere. */
function modalDialogOpen(): boolean {
  return (
    document.querySelector('[role="dialog"][aria-modal="true"], [role="alertdialog"]') !== null
  );
}

/**
 * Files dropped on a pane: paste them into the session of the tab it shows
 * (`fileDrop.ts` `pasteDroppedPaths`: focus the pane, paste through tmux —
 * unquoted for a harness, backslash-escaped for a shell). False, and nothing
 * pasted, when the tab has no session, nothing usable was dropped, the pane
 * is the spotlight's (a project the user is not in), or a modal dialog is
 * open.
 */
function routeFileDrop(event: NativeFileDropEvent, snapshot: GridSnapshot | null): boolean {
  const paneId = idOf(event.pane);
  const paths = Array.isArray(event.paths)
    ? event.paths.filter((path): path is string => typeof path === "string" && path !== "")
    : [];
  if (!paneId || paths.length === 0) return false;
  if (snapshot?.panes.find((pane) => pane.id === paneId)?.spotlight === true) return false;
  if (modalDialogOpen()) return false;
  const sessionId = snapshotTab(snapshot, paneId, idOf(event.tab))?.sessionId;
  if (!sessionId) return false;
  pasteDroppedPaths(sessionId, paths);
  return true;
}

// ---- broadcast from native terminals ------------------------------------------

/** An `input` event: bytes typed into a native terminal, which Rust already
 *  wrote to that session and forwards because the session is in the input
 *  mirror (`native_grid_set_input_mirror`). */
export interface NativeInputEvent {
  sessionId?: unknown;
  base64?: unknown;
}

/**
 * The natively drawn sessions whose typed input broadcast mirrors: every one
 * that is a broadcast member while broadcast is on (`broadcastStore.ts`),
 * sorted; empty when broadcast is off.
 */
export function inputMirrorSessions(nativeSessions: ReadonlySet<string>): string[] {
  if (!isBroadcastActive()) return [];
  return [...nativeSessions].filter((id) => isBroadcastMember(id)).sort();
}

/** Standard or URL-safe base64, padding optional; null when unreadable. */
function decodeBase64(text: string): Uint8Array | null {
  try {
    const normalized = text.replace(/-/g, "+").replace(/_/g, "/");
    const padded = normalized + "=".repeat((4 - (normalized.length % 4)) % 4);
    const binary = atob(padded);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    return bytes;
  } catch {
    return null;
  }
}

/** One streaming decoder per source session, so a character whose bytes
 *  arrive in two `input` events is mirrored whole. */
const inputDecoders = new Map<string, TextDecoder>();
const PASTE_START = "\x1b[200~";
const PASTE_END = "\x1b[201~";
const inputPastes = new Map<string, { parts: string[]; recipients: string[] }>();
const broadcastWrites = new Map<string, Promise<void>>();

function enqueueBroadcast(sessionId: string, keys: string): void {
  if (keys === "") return;
  const write = () =>
    invoke("terminal_send_keys", { sessionId, keys }).then(
      () => undefined,
      (error: unknown) => console.error("[nativeGrid] broadcast terminal_send_keys failed", error),
    );
  const previous = broadcastWrites.get(sessionId);
  const next = previous ? previous.then(write) : write();
  broadcastWrites.set(sessionId, next);
  void next.then(() => {
    if (broadcastWrites.get(sessionId) === next) broadcastWrites.delete(sessionId);
  });
}

/**
 * What a terminal writes back on its own — replies to the program's queries
 * and reports of what happened to the terminal — rather than what the user
 * typed. Each is meant for the program in its own pane only; mirrored into
 * another pane it is noise at best, and a focus report once aborted parked
 * permission prompts in agent panes. No key of a legacy or kitty keyboard
 * encoding produces one, with one exception noted below.
 */
/* eslint-disable no-control-regex -- these are escape sequences by design */
const TERMINAL_REPLIES: readonly RegExp[] = [
  // Focus in / out (DECSET 1004).
  /\x1b\[[IO]/,
  // Device attributes: primary `CSI ? … c`, secondary `CSI > … c`.
  /\x1b\[[?>][\d;]*c/,
  // Status reports (`CSI … n`, `CSI ? … n`) and the cursor position report
  // `CSI row ; col R` (DEC's `CSI ? row ; col ; page R`). Modified F3 in the
  // legacy encoding (`CSI 1 ; 2 R`, Shift+F3) reads the same; it is dropped
  // with it, as no program can tell the two apart either.
  /\x1b\[\??[\d;]*n/,
  /\x1b\[\??\d+;\d+(?:;\d+)?R/,
  // Mode reports (DECRPM, `CSI ? mode ; value $ y`) and the kitty keyboard
  // flags reply (`CSI ? flags u`; a key in that protocol has no `?`).
  /\x1b\[\??\d+;\d+\$y/,
  /\x1b\[\?\d*u/,
  // Window reports (XTWINOPS: `CSI 1 t`, `CSI 4 ; h ; w t`, `CSI 8 ; rows ;
  // cols t`, …) and the in-band size report (mode 2048: `CSI 48 ; rows ;
  // cols ; height ; width t`). No key ends in `t`.
  /\x1b\[\d+(?:;\d+)*t/,
  // Graphics and modifier-key settings replies (XTSMGRAPHICS `CSI ? … S`,
  // XTQMODKEYS `CSI > … m`): no key encoding starts with `?` or `>`.
  /\x1b\[\?\d+(?:;\d+)*S/,
  /\x1b\[>\d+(?:;\d+)*m/,
  // OSC replies, ended by BEL or ST: colours (OSC 4, 5, 10–19 `rgb:…`), the
  // clipboard (OSC 52 `52 ; c ; <base64>` answers a clipboard read — a paste
  // arrives as bracketed paste, never as OSC 52), the title reports
  // (`OSC l …`, `OSC L …`) and any other numbered one. A key never starts an
  // OSC: Alt+] alone is `ESC ]` with no number and no terminator.
  /\x1b\](?:\d+(?:;[^\x07\x1b]*)?|[lL][^\x07\x1b]*)(?:\x07|\x1b\\)/,
  // DCS replies, ended by ST: XTVERSION (`DCS > | name`), XTGETTCAP (`DCS
  // 1 + r …`, `DCS 0 + r`) and DECRQSS (`DCS 1 $ r …`, `DCS 0 $ r`). Only
  // these shapes: Alt+Shift+P alone is `ESC P`.
  /\x1bP(?:>\||[01][+$]r)[^\x1b]*\x1b\\/,
  // Kitty graphics replies (APC `ESC _ G … ST`); Alt+_ alone is `ESC _`.
  /\x1b_G[^\x1b]*\x1b\\/,
  // Mouse reports: SGR (`CSI < b ; x ; y M` / `m`) and X10 (`CSI M` and
  // three bytes) — positions in the source pane mean nothing in another.
  /\x1b\[<\d+;\d+;\d+[Mm]/,
  /\x1b\[M[\s\S]{3}/,
];
/* eslint-enable no-control-regex */

const TERMINAL_REPLY = new RegExp(TERMINAL_REPLIES.map((re) => re.source).join("|"), "g");

/**
 * `keys` without the terminal's own replies and reports (`TERMINAL_REPLIES`),
 * for broadcast: what is left is what the user typed, in order. A chunk that
 * was only replies comes back empty.
 */
export function stripTerminalReplies(keys: string): string {
  return keys.includes("\x1b") ? keys.replace(TERMINAL_REPLY, "") : keys;
}

/**
 * Broadcast what was typed into a native terminal: when broadcast is on and
 * the source session is a member, send the same keys to every OTHER member
 * with `terminal_send_keys`. Never to the source — Rust wrote
 * them there already. A member drawn natively receives them through tmux,
 * not through its native terminal, so they never come back as its `input`.
 * Only what the user typed is mirrored: the terminal's own replies and
 * reports are stripped first (`stripTerminalReplies`).
 */
function mirrorNativeInput(event: NativeInputEvent): void {
  const source = idOf(event.sessionId);
  if (!source || typeof event.base64 !== "string") return;
  if (!isBroadcastActive() || !isBroadcastMember(source)) {
    inputDecoders.delete(source);
    inputPastes.delete(source);
    return;
  }
  const bytes = decodeBase64(event.base64);
  if (!bytes || bytes.length === 0) return;
  let decoder = inputDecoders.get(source);
  if (!decoder) {
    decoder = new TextDecoder();
    inputDecoders.set(source, decoder);
  }
  let keys = decoder.decode(bytes, { stream: true });
  const recipients = broadcastMemberIds().filter((id) => id !== source);
  // Ghostty emits the paste envelope and its contents as separate writes.
  // Send a whole envelope in one IPC so the recipient's key reader treats
  // newlines and control keys in its contents as pasted text.
  while (keys !== "") {
    const paste = inputPastes.get(source);
    if (paste) {
      const end = keys.indexOf(PASTE_END);
      if (end < 0) {
        paste.parts.push(keys);
        return;
      }
      paste.parts.push(keys.slice(0, end + PASTE_END.length));
      const framed = paste.parts.join("");
      for (const id of paste.recipients) {
        if (recipients.includes(id)) enqueueBroadcast(id, framed);
      }
      inputPastes.delete(source);
      keys = keys.slice(end + PASTE_END.length);
    } else {
      const start = keys.indexOf(PASTE_START);
      const typed = stripTerminalReplies(start < 0 ? keys : keys.slice(0, start));
      for (const id of recipients) enqueueBroadcast(id, typed);
      if (start < 0) return;
      inputPastes.set(source, { parts: [PASTE_START], recipients });
      keys = keys.slice(start + PASTE_START.length);
    }
  }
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

// The actions of the grid's pane header (contract 4).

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
  // A spotlight orphan has no layout pane: nothing to focus.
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
  /** What the grid shows, `<project>|<worktree scope>`. A project switch is
   *  instant; a scope switch moves the panes that stay, as on the web
   *  (`sameView`). */
  viewKey: () => string;
}

/** How long after the last native divider move the drag counts as over. */
const DIVIDER_IDLE_MS = 160;
/** rAF does not run while the webview is hidden; publish anyway after this. */
const FLUSH_FALLBACK_MS = 100;

interface Gathered {
  input: Omit<GridSnapshotInput, "animate">;
  bindings: Map<string, GridDividerBinding>;
  view: string;
}

/** Consecutive failed `native_grid_apply` calls before the user is told. */
const APPLY_FAILURES_BEFORE_TOAST = 3;

/** Delay before a rejected snapshot is published again: 250 ms after the first
 *  failure, doubling up to 5 s. */
export function applyRetryDelay(failures: number): number {
  return Math.min(5_000, 250 * 2 ** Math.max(0, failures - 1));
}

/**
 * Drive the native grid from the web grid once the library has loaded
 * (`nativeGridActive` once it applied a snapshot).
 */
export function useNativeGrid(options: NativeGridOptions): void {
  loadNativeLibraryStatus();
  createEffect(() => {
    const root = options.root();
    if (libraryStatus()?.state !== "loaded" || !root) return;
    untrack(() => runGrid(root, options));
  });
}

function runGrid(root: HTMLElement, options: NativeGridOptions): void {
  let disposed = false;
  /** A snapshot was applied: the grid draws the panes. */
  let applied = false;
  /** `native_grid_apply` calls that failed in a row. */
  let applyFailures = 0;
  let lastKey = "";
  let lastMotion: GridMotionKey | null = null;
  let latest: Gathered | null = null;
  /** The snapshot last sent: what the grid shows, so what its events name. */
  let published: GridSnapshot | null = null;
  /** The input mirror last sent (`inputMirrorSessions`, newline-joined);
   *  null before the first, which is always sent. */
  let lastInputMirror: string | null = null;
  let bindings = new Map<string, GridDividerBinding>();
  const lastRects = new Map<string, LayoutRect>();
  let flushFrame = 0;
  let flushTimer: ReturnType<typeof setTimeout> | null = null;
  /** See `settle`. */
  let forcePublish = false;
  let forceAnimate = false;
  let lastDividerMoveAt = Number.NEGATIVE_INFINITY;
  let dividerIdleTimer: ReturnType<typeof setTimeout> | null = null;
  // Keyed by divider: a junction handle moves two or three splits at once.
  const pendingDividerMoves = new Map<string, { binding: GridDividerBinding; boundary: number }>();
  let dividerFrame = 0;

  const [bounds, setBounds] = createSignal<GridBounds>(readBounds(root), { equals: sameBounds });
  const [theme, setTheme] = createSignal<GridTheme>(readGridTheme(root));
  const [gap, setGap] = createSignal(readGap(root));

  // ---- inputs ----------------------------------------------------------------

  const onWindowResize = (): void => {
    setBounds(readBounds(root));
  };
  const resizeObserver = new ResizeObserver(onWindowResize);
  resizeObserver.observe(root);
  window.addEventListener("resize", onWindowResize);

  const refreshTheme = (): void => {
    if (disposed) return;
    setTheme(readGridTheme(root));
    setGap(readGap(root));
  };
  const unsubscribeTheme = subscribeThemeChange(() => refreshTheme());
  // The motion is empty under reduced motion; follow the preference live.
  const reducedMotion = (() => {
    try {
      return window.matchMedia?.("(prefers-reduced-motion: reduce)") ?? null;
    } catch {
      return null;
    }
  })();
  const onReducedMotion = (): void => refreshTheme();
  reducedMotion?.addEventListener?.("change", onReducedMotion);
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
    // doppel's space fills the grid area: no pane is drawn under it, none
    // holds the keyboard, and nothing can be dropped or resized.
    const doppel = doppelSpaceOpen();
    const currentBounds = bounds();
    const tree = options.tree();
    // A drag preview is project-view only: the spotlight has no drops.
    const preview = crossProject || doppel ? null : options.preview();
    const collected = collectGridPanes({
      surfaces: options.surfaces(),
      panes: runtimeLayoutStore.panes,
      crossProject,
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
      projectName: (slug) => projectBySlug().get(slug)?.name,
      reviewLinked: (sessionId) => isReviewLinked(sessionId),
      doppelAttribution: (sessionId) => {
        const match = doppelItemForSession(sessionId);
        return match ? doppelAttribution(match.item) : undefined;
      },
      sessionUsage: (sessionId) => paneUsage(usageReport(), sessionId),
      suggestedCommands: (sessionId, kind) => gridCommands(sessionId, kind),
      // The entrance only where the web plays one (not under reduced motion).
      entering: theme().motion.enter ? enteringPaneIds() : undefined,
    });
    const panes = doppel ? collected.map((pane) => ({ ...pane, visible: false })) : collected;
    if (panes.some((pane) => pane.visible && pane.reviewable)) void initUsage();
    for (const pane of panes) {
      if (pane.visible && pane.rect) lastRects.set(pane.id, pane.rect);
    }
    const cell = focusedPaneId();
    const activeTab = cell ? runtimeLayoutStore.panes[cell]?.activeTabId : undefined;
    const focused = crossProject
      ? (panes.find(
          (pane) => pane.visible && pane.cellId === cell && pane.activeTabId === activeTab,
        )?.id ??
        panes.find((pane) => pane.visible && pane.cellId === cell && cell !== null)?.id ??
        null)
      : cell;
    const dividers =
      crossProject || doppel
        ? { dividers: [], bindings: new Map<string, GridDividerBinding>() }
        : gridDividers(tree, currentBounds);
    latest = {
      input: {
        bounds: currentBounds,
        gap: gap(),
        maximized: crossProject || doppel ? null : options.maximized(),
        // While the review picker (web) is open, no pane is focused for the
        // grid: a change to null makes it hand the keyboard to the webview,
        // so Enter / Escape reach the picker rather than a native terminal.
        // Closing the picker restores the real focus, and with it the
        // terminal's keyboard.
        focused: pendingReviewPicker() !== null || doppel ? null : focused,
        // Pane drag-and-drop works in the project view only, as on the web.
        dropTargets: !crossProject && !doppel,
        drag: preview ? gridDrag(preview, tree) : null,
        panes,
        dividers: dividers.dividers,
        theme: theme(),
      },
      bindings: dividers.bindings,
      view: doppel
        ? "doppel"
        : `${crossProject ? `x:${options.crossProjectMode()}` : options.viewKey()}`,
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
    const draft: GridSnapshotInput = { ...input, animate: null };
    const key = JSON.stringify(buildGridSnapshot(draft));
    if (key === lastKey && !force) return;
    const nextMotion = motionKey(draft, view);
    const gesture =
      performance.now() - lastDividerMoveAt < DIVIDER_IDLE_MS ||
      root.classList.contains("is-resizing") ||
      root.classList.contains(WINDOW_RESIZE_ACTIVE_CLASS);
    // The web's motion for this kind of change, as its surfaces run it: the
    // drag preview reflow while a native drag is on (`data-native-drag`) or a
    // preview shows, the zoom while a maximize / restore animates
    // (`.maximize-anim`), else a plain reflow. None during gestures: the web
    // frames track those 1:1.
    const motion = gesture
      ? null
      : layoutMotion(input.theme.motion, {
          dragging: root.dataset.nativeDrag === "1" || !!draft.drag,
          maximizing: untrack(maximizeAnim),
        });
    let animate = decideAnimate({ previous: lastMotion, next: nextMotion, gesture, motion });
    if (
      animateAnyway &&
      lastMotion !== null &&
      sameView(lastMotion.view, nextMotion.view) &&
      lastMotion.bounds === nextMotion.bounds
    ) {
      animate = motion;
    }
    lastKey = key;
    lastMotion = nextMotion;
    bindings = latest.bindings;
    const snapshot = buildGridSnapshot({ ...draft, animate });
    const routed = new Set<string>();
    for (const pane of snapshot.panes) {
      for (const tab of pane.tabs) if (tab.nativeBody && tab.sessionId) routed.add(tab.sessionId);
    }
    published = snapshot;
    syncNativeTerminalSessions(routed);
    void invoke("native_grid_apply", { snapshot })
      .then(() => {
        if (disposed) return;
        applyFailures = 0;
        noteNativeSessions(routed);
        if (!applied) {
          applied = true;
          setGridActive(true);
        }
        requestScan();
      })
      .catch((error: unknown) => {
        if (disposed) return;
        if (!noteApplyFailure(error)) return;
        // The grid does not have this snapshot. Forget it was sent, or an
        // unchanged layout would never be published again, and try again
        // without waiting for the layout to change.
        if (lastKey === key) lastKey = "";
        scheduleApplyRetry();
      });
  }

  // Re-publish after a rejected snapshot, backing off while it keeps failing.
  // A flush that runs first (the layout changed) clears the timer.
  function scheduleApplyRetry(): void {
    if (disposed || flushFrame !== 0 || flushTimer !== null) return;
    flushTimer = setTimeout(flush, applyRetryDelay(applyFailures));
  }

  // A snapshot the grid did not take leaves the panes undrawn. The library
  // gone (`unavailable:`) is the error screen's case; any other failure is
  // told once it repeats, while the next snapshot tries again.
  // Returns whether publishing again can help (it cannot without the library).
  function noteApplyFailure(error: unknown): boolean {
    const message = error instanceof Error ? error.message : String(error);
    console.warn("[nativeGrid] apply failed", error);
    if (message.startsWith("unavailable:")) {
      setLibraryStatus({
        state: "missing",
        reason: message.slice("unavailable:".length).trim() || message,
      });
      return false;
    }
    applyFailures += 1;
    if (applyFailures !== APPLY_FAILURES_BEFORE_TOAST) return true;
    toast.error("raum couldn't draw its terminals", {
      description: `${message} Your sessions keep running; reload raum (⌘R) to try again.`,
    });
    return true;
  }

  // ---- events ----------------------------------------------------------------

  // Broadcast: Rust forwards what is typed into a native terminal (`input`)
  // only for the sessions named here, so keep it in step with broadcast
  // membership and with the sessions the grid draws. Sent once when the grid
  // starts — the backend outlives a webview reload and may still mirror the
  // old page's members — and then on change only.
  createEffect(() => {
    const sessionIds = inputMirrorSessions(nativeSessions());
    const key = sessionIds.join("\n");
    if (key === lastInputMirror || disposed) return;
    lastInputMirror = key;
    // A session that is no longer mirrored takes its decoder with it: kept, it
    // would hold half a character typed before broadcast went off and put it
    // in front of the next keys.
    const mirrored = new Set(sessionIds);
    for (const id of inputDecoders.keys()) {
      if (mirrored.has(id)) continue;
      inputDecoders.delete(id);
      inputPastes.delete(id);
    }
    void invoke("native_grid_set_input_mirror", { sessionIds }).catch(() => {});
  });

  const drags = createGridDragHandler(settle);

  // While the native grid drags a pane or a tab it shrinks every other pane
  // (`drag-active`). A pane with a web body is see-through there — its body
  // is this web surface — so the web surfaces shrink in step, with the same
  // scale and timing (`--dnd-pane-shrink`). The dragged pane's own surface is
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
    // The web surfaces skip their position settle until it clears
    // (`.is-resizing` in styles.css), so they track the native dividers 1:1.
    root.classList.add("is-resizing");
    if (dividerIdleTimer !== null) clearTimeout(dividerIdleTimer);
    dividerIdleTimer = setTimeout(() => {
      dividerIdleTimer = null;
      root.classList.remove("is-resizing");
    }, DIVIDER_IDLE_MS);
  }

  function applyDividerMove(): void {
    dividerFrame = 0;
    const moves = [...pendingDividerMoves.values()];
    pendingDividerMoves.clear();
    if (disposed) return;
    for (const move of moves) {
      setSplitRatiosByBoundary({
        axis: move.binding.axis,
        leftLeafIds: move.binding.leftLeafIds,
        rightLeafIds: move.binding.rightLeafIds,
        visibleLeafIds: move.binding.visibleLeafIds,
        boundary: move.boundary,
      });
    }
  }

  // Whether the grid's chrome may change pane `paneId`: a pane of the
  // project view the published snapshot shows. The spotlight's panes are
  // read-only (contract 9: `spotlight`) — their tabs, buttons and menus belong
  // to projects the user is not in, and their layout stays as it is. The grid
  // sends them nothing but `focus` and the body's menu; anything else that
  // arrives for one is dropped here.
  const chromeEditable = (paneId: unknown): boolean => {
    const id = idOf(paneId);
    if (!id || options.crossProjectMode() !== null) return false;
    const pane = published?.panes.find((p) => p.id === id);
    return pane !== undefined && pane.spotlight !== true;
  };

  handleEvent = (event) => {
    if (disposed) return;
    switch (event.type) {
      case "focus":
        // Sent by every press in a pane, which the webview never sees: what
        // closes on a press elsewhere (the doppel chat, toasts) hears it here.
        notifyGridPress();
        focusFromGrid(
          published?.panes.find((pane) => pane.id === event.pane)?.cellId ?? event.pane,
          event.tab,
        );
        return;
      case "tab-select":
        if (chromeEditable(event.pane)) setActiveTabId(event.pane, event.tab);
        return;
      case "tab-close":
        if (chromeEditable(event.pane)) closeTab(event.pane, event.tab);
        return;
      case "tab-new":
        if (chromeEditable(event.pane)) addTab(event.pane);
        return;
      case "pane-minimize":
        if (chromeEditable(event.pane)) minimize(event.pane);
        return;
      case "pane-maximize-toggle":
        if (chromeEditable(event.pane) && runtimeLayoutStore.panes[event.pane]) {
          toggleMaximize(event.pane);
        }
        return;
      case "pane-close":
        if (chromeEditable(event.pane)) closePane(event.pane);
        return;
      case "divider-move": {
        const key = dividerKey(pathOf(event), event.index);
        const binding = bindings.get(key);
        if (!binding || !Number.isFinite(event.position)) return;
        markDividerGesture();
        // Coalesce to one store update per divider per frame.
        pendingDividerMoves.set(key, { binding, boundary: event.position / LAYOUT_UNIT });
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
      case "context-menu": {
        // A body's menu is its pane's own (`terminal-pane.tsx`); a header's is
        // the tab menu.
        if (event.area === "body") {
          routeBodyContextMenu(event, published);
          return;
        }
        const pane = idOf(event.pane);
        const tab = idOf(event.tab);
        const x = finiteOf(event.x);
        const y = finiteOf(event.y);
        // The tab menu (`tab-menu.tsx`), at the window point of the click.
        if (pane && tab && x !== null && y !== null && chromeEditable(pane)) {
          openTabMenu({ cellId: pane, tabId: tab, x, y });
        }
        return;
      }
      case "search-result":
      case "scroll-state":
      case "terminal-surface":
        applyNativeTerminalEvent(event.type, event);
        return;
      case "file-drop":
        routeFileDrop(event, published);
        return;
      case "input":
        mirrorNativeInput(event);
        return;
      case "output-activity": {
        // Session output never reaches the webview; the backend reports it
        // (at most once a second per session, routed or not), so output
        // recency — auto-dock included — sees every pane.
        const sessionId = idOf(event.sessionId);
        if (sessionId) markOutput(sessionId);
        return;
      }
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
        if (pane && chromeEditable(pane)) startReview(pane, idOf(event.tab) ?? undefined);
        return;
      }
      case "pane-reference": {
        // The header's link button: copy that tab's session reference. The
        // backend writes the clipboard; this click never reached the webview.
        const pane = idOf(event.pane);
        if (pane && chromeEditable(pane)) {
          void copySessionReference(snapshotTab(published, pane, idOf(event.tab))?.sessionId);
        }
        return;
      }
      case "command-press": {
        // A suggested command's run button in the terminal: it runs where
        // the user chose for the agent, or opens the menu of where to run it
        // (`terminal-grid/command-menu.tsx`) under the button — the first
        // time, and on a right-click (`menu`).
        const pane = idOf(event.pane);
        const tab = idOf(event.tab);
        const x = finiteOf(event.x);
        const y = finiteOf(event.y);
        if (!pane || !tab || typeof event.index !== "number" || x === null || y === null) return;
        if (!chromeEditable(pane)) return;
        const sessionId = snapshotTab(published, pane, tab)?.sessionId;
        const layout = runtimeLayoutStore.panes[pane];
        if (!sessionId || !layout) return;
        const layoutTab = layout.tabs.find((t) => t.id === tab);
        pressCommand(
          {
            target: {
              sessionId,
              cellId: pane,
              projectSlug: layoutTab?.projectSlug ?? layout.projectSlug,
              worktreeId: layoutTab?.worktreeId ?? layout.worktreeId,
            },
            kind: layout.kind as AgentKind,
            index: event.index,
            x,
            y,
          },
          event.menu === true,
        );
        return;
      }
      case "tab-rename": {
        const pane = idOf(event.pane);
        const tab = idOf(event.tab);
        // `setTabLabel` trims and clears on an empty label.
        if (pane && tab && typeof event.label === "string" && chromeEditable(pane)) {
          setTabLabel(pane, tab, event.label);
        }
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
    if (disposed || !applied) return;
    if (document.visibilityState === "hidden") return;
    lastScanAt = performance.now();
    // Cheap check for moves no observer reports (the canvas shifting with the
    // window or the sidebar).
    setBounds(readBounds(root));
    const b = untrack(bounds);
    const overlays = findGridOverlays(root, {
      left: b.x,
      top: b.y,
      right: b.x + b.width,
      bottom: b.y + b.height,
    });
    // A fade in progress changes what shows without a DOM mutation: follow
    // it at the scan's pace instead of waiting for the heartbeat.
    if (overlays.settling) requestScan();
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
  // the grid (or taken one away). An overlay that starts closing is scanned
  // at once: the grid fades its terminals back in on the overlay's own clock,
  // which has already started.
  const mutations = new MutationObserver((records) => {
    const closing = records.some(
      (record) =>
        record.type === "attributes" &&
        record.target instanceof Element &&
        record.target.matches(CLOSING_OVERLAY),
    );
    if (!closing) {
      requestScan();
      return;
    }
    if (scanTimer !== null) clearTimeout(scanTimer);
    scan();
  });
  mutations.observe(document.body, {
    childList: true,
    subtree: true,
    attributes: true,
    attributeFilter: [
      "class",
      "style",
      "hidden",
      "open",
      "aria-hidden",
      "data-expanded",
      "data-closed",
      "data-removed",
    ],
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
    reducedMotion?.removeEventListener?.("change", onReducedMotion);
    unsubscribeTheme();
    handleEvent = null;
    published = null;
    if (lastInputMirror !== null && lastInputMirror !== "") {
      lastInputMirror = "";
      void invoke("native_grid_set_input_mirror", { sessionIds: [] }).catch(() => {});
    }
    inputDecoders.clear();
    inputPastes.clear();
    syncNativeTerminalSessions(new Set<string>());
    noteNativeSessions(new Set<string>());
    applied = false;
    setDragShrink(false, null);
    setGridActive(false);
    void invoke("native_grid_destroy").catch(() => {});
  }

  onCleanup(stop);
}
