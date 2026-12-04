import type { AgentKind } from "./agentKind";
import type { Rect } from "./layoutTree";
import type { ShellRunRequest } from "./suggestedCommands";
import type { PaneContent, PromptAuthor, RuntimeCell } from "../stores/runtimeLayoutStore";
import type { TerminalRecord } from "../stores/terminalStore";

export type SurfaceSource = "layout" | "orphan";

/**
 * One mounted terminal presentation. Deliberately carries NO focus state:
 * focus changes would otherwise rerun the whole-session projection on every
 * pane click. `<TerminalSurfaceHost>` derives `active` from the scalar
 * focused-cell signal instead.
 */
export interface TerminalSurfaceDescriptor {
  key: string;
  source: SurfaceSource;
  kind: AgentKind;
  sessionId?: string;
  cellId?: string;
  tabId?: string;
  projectSlug?: string;
  worktreeId?: string;
  rect: Rect | null;
  visible: boolean;
  maximized: boolean;
  /** Cross-harness review: forwarded into the next `terminal_spawn`. Set on
   *  the tab when a review is started for the pane; cleared once consumed. */
  initialPrompt?: string;
  /** Who wrote `initialPrompt`; forwarded with it as `prompt_author`. */
  promptAuthor?: PromptAuthor;
  /** Cross-harness review: forwarded into the next `terminal_spawn` as
   *  `model_override`. Set by the pre-spawn picker; cleared once consumed. */
  modelOverride?: { model: string; effort?: string };
  /** A managed run to launch with this shell pane. */
  initialRun?: ShellRunRequest;
  /** Mirrors `TerminalRecord.recoverable_after_reboot` for the surface's
   *  session. Drives `<TerminalPane>`'s auto-fire of `terminal_respawn_dead`
   *  on first mount when the previous tmux server died across a reboot. */
  recoverableAfterReboot?: boolean;
}

/**
 * Shallow field-by-field equality for one surface. `TerminalSurfaceLayer`
 * uses it to hand the SAME descriptor object back to a host when nothing that
 * host cares about changed, so an unrelated re-projection doesn't cascade
 * through every host's memos. Deliberately explicit rather than a JSON
 * round-trip: serialization is both slower and silently wrong on `undefined`.
 * Every field of `TerminalSurfaceDescriptor` must appear here — including
 * session, recovery and pending review-spawn inputs, which must keep
 * propagating.
 */
export function sameSurfaceDescriptor(
  a: TerminalSurfaceDescriptor,
  b: TerminalSurfaceDescriptor,
): boolean {
  return (
    a.key === b.key &&
    a.source === b.source &&
    a.kind === b.kind &&
    a.sessionId === b.sessionId &&
    a.cellId === b.cellId &&
    a.tabId === b.tabId &&
    a.projectSlug === b.projectSlug &&
    a.worktreeId === b.worktreeId &&
    a.visible === b.visible &&
    a.maximized === b.maximized &&
    a.initialPrompt === b.initialPrompt &&
    a.promptAuthor === b.promptAuthor &&
    a.initialRun?.runId === b.initialRun?.runId &&
    a.recoverableAfterReboot === b.recoverableAfterReboot &&
    sameRect(a.rect, b.rect) &&
    sameModelOverride(a.modelOverride, b.modelOverride)
  );
}

function sameRect(a: Rect | null, b: Rect | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.id === b.id && a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h;
}

function sameModelOverride(
  a: TerminalSurfaceDescriptor["modelOverride"],
  b: TerminalSurfaceDescriptor["modelOverride"],
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.model === b.model && a.effort === b.effort;
}

export interface ProjectTerminalSurfacesArgs {
  cells: readonly RuntimeCell[];
  /** Panes that are registered (in `runtimeLayoutStore.panes`) but not in
   *  the BSP `tree` — minimized harnesses living in the dock. They produce
   *  invisible, no-rect surfaces so their pane stays mounted across the
   *  in-tree → off-tree transition. */
  offTreePanes?: readonly PaneContent[];
  activeRectMap: ReadonlyMap<string, Rect>;
  minimizedPaneIds: ReadonlySet<string>;
  crossProjectMode: string | null;
  projectedSessionIds: readonly string[];
  projectedRectMap: ReadonlyMap<string, Rect>;
  terminalById: Readonly<Record<string, TerminalRecord | undefined>>;
  maximizedPaneId: string | null;
  /**
   * Speculative cell rects from the drag preview tree. When present, takes
   * precedence over `activeRectMap` so the surfaces reflow in lockstep with
   * the native grid's previewed landing. Cross-project mode still wins
   * (`projectedRectMap` is consulted first).
   */
  previewRectMap?: ReadonlyMap<string, Rect> | null;
}

function isAgentKind(kind: RuntimeCell["kind"]): kind is AgentKind {
  return kind !== "empty";
}

function isPaneAgentKind(kind: PaneContent["kind"]): kind is AgentKind {
  return kind !== "empty";
}

function rankSurface(surface: TerminalSurfaceDescriptor, activeTab: boolean): number {
  let rank = 0;
  if (surface.visible) rank += 100;
  if (surface.source === "layout") rank += 20;
  if (activeTab) rank += 10;
  if (surface.rect) rank += 1;
  return rank;
}

export function projectTerminalSurfaces(
  args: ProjectTerminalSurfacesArgs,
): TerminalSurfaceDescriptor[] {
  const sessionOwners = new Map<string, { surface: TerminalSurfaceDescriptor; rank: number }>();
  const unsessioned: TerminalSurfaceDescriptor[] = [];
  const projectedIds = new Set(args.projectedSessionIds);
  const ownedSessions = new Set<string>();
  const isCrossProject = args.crossProjectMode !== null;

  const addLayoutSurface = (surface: TerminalSurfaceDescriptor, activeTab: boolean): void => {
    if (!surface.sessionId) {
      if (!surface.visible) return;
      unsessioned.push(surface);
      return;
    }
    ownedSessions.add(surface.sessionId);
    const rank = rankSurface(surface, activeTab);
    const existing = sessionOwners.get(surface.sessionId);
    if (!existing || rank > existing.rank) {
      sessionOwners.set(surface.sessionId, { surface, rank });
    }
  };

  for (const cell of args.cells) {
    if (!isAgentKind(cell.kind)) continue;
    const committedRect = args.activeRectMap.get(cell.id) ?? null;
    // A drag preview routes every cell to its previewed rect.
    const previewRect = args.previewRectMap?.get(cell.id) ?? null;
    const activeRect = previewRect ?? committedRect;
    // Siblings of a maximized pane stay rendered at their committed rects so
    // the maximize/restore animation can grow/shrink the maximized pane over
    // them without the others snapping in and out. The `.pane-maximized`
    // rule's z-index lifts the maximized surface above siblings within the
    // surface layer, so they're visually covered for the duration of the
    // maximize state without needing to be hidden.
    const normalCellVisible =
      !isCrossProject && activeRect !== null && !args.minimizedPaneIds.has(cell.id);

    for (const tab of cell.tabs) {
      const activeTab = tab.id === cell.activeTabId;
      const sessionId = tab.sessionId;
      const projectedRect = sessionId ? (args.projectedRectMap.get(sessionId) ?? null) : null;
      const crossVisible =
        isCrossProject &&
        sessionId !== undefined &&
        projectedRect !== null &&
        projectedIds.has(sessionId);
      const normalVisible = normalCellVisible && activeTab;
      const visible = normalVisible || crossVisible;
      const rect = crossVisible ? projectedRect : normalVisible ? activeRect : null;
      const projectSlug = tab.projectSlug ?? cell.projectSlug;
      const worktreeId = tab.worktreeId ?? cell.worktreeId;
      const maximized = visible && !isCrossProject && args.maximizedPaneId === cell.id;

      addLayoutSurface(
        {
          key: tab.id,
          source: "layout",
          kind: cell.kind,
          sessionId,
          cellId: cell.id,
          tabId: tab.id,
          projectSlug,
          worktreeId,
          rect,
          visible,
          maximized,
          initialPrompt: tab.initialPrompt,
          promptAuthor: tab.promptAuthor,
          modelOverride: tab.modelOverride,
          initialRun: tab.pendingRun,
          recoverableAfterReboot: sessionId
            ? !!args.terminalById[sessionId]?.recoverable_after_reboot
            : false,
        },
        activeTab,
      );
    }
  }

  // Off-tree minimized panes: emit invisible/no-rect descriptors keyed on
  // `tab.id` so the pane stays mounted across the in-tree → off-tree
  // transition (parking keeps it mounted too). The surface layer hides them via
  // `visible: false` (no positioning, `display: none`).
  for (const pane of args.offTreePanes ?? []) {
    if (!isPaneAgentKind(pane.kind)) continue;
    for (const tab of pane.tabs) {
      const projectSlug = tab.projectSlug ?? pane.projectSlug;
      const worktreeId = tab.worktreeId ?? pane.worktreeId;
      addLayoutSurface(
        {
          key: tab.id,
          source: "layout",
          kind: pane.kind,
          sessionId: tab.sessionId,
          cellId: pane.id,
          tabId: tab.id,
          projectSlug,
          worktreeId,
          rect: null,
          visible: false,
          maximized: false,
          recoverableAfterReboot: tab.sessionId
            ? !!args.terminalById[tab.sessionId]?.recoverable_after_reboot
            : false,
        },
        tab.id === pane.activeTabId,
      );
    }
  }

  for (const [sessionId, record] of Object.entries(args.terminalById)) {
    if (ownedSessions.has(sessionId)) continue;
    if (!record || record.kind === "shell") continue;
    const projectedRect = args.projectedRectMap.get(sessionId) ?? null;
    const visible = isCrossProject && projectedRect !== null && projectedIds.has(sessionId);
    if (!visible) continue;
    sessionOwners.set(sessionId, {
      rank: 0,
      surface: {
        key: `orphan:${sessionId}`,
        source: "orphan",
        kind: record.kind,
        sessionId,
        projectSlug: record.project_slug ?? undefined,
        worktreeId: record.worktree_id ?? undefined,
        rect: visible ? projectedRect : null,
        visible,
        maximized: false,
        recoverableAfterReboot: !!record.recoverable_after_reboot,
      },
    });
  }

  return [...unsessioned, ...Array.from(sessionOwners.values(), (entry) => entry.surface)];
}
