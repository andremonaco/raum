/**
 * Bottom dock.
 *
 * A strip at the bottom of the terminal grid that only exists while it has
 * something to show — with no chips it renders nothing and the grid takes the
 * full height. Houses a horizontally-scrolling row of chips:
 *
 *   • one per minimized pane — harness icon, a live state badge, the output
 *     snippet captured at minimize-time, and a relative timestamp. Click
 *     restores the pane into the grid.
 *   • one per orphaned session of the active project, or of no project (a
 *     tmux session with no pane, its program running or exited), so it stays
 *     reachable until restored or killed.
 */

import { Component, For, Show, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { kindDisplayLabel, type AgentKind } from "../lib/agentKind";
import { listTerminals } from "../lib/terminalRegistry";
import { activateView } from "../lib/viewActivation";
import {
  adoptOrphanSession,
  minimizedPaneIds,
  runtimeLayoutStore,
  setFocusedPaneId,
  placedSessionIds,
} from "../stores/runtimeLayoutStore";
import type { PaneContent, RuntimeCell } from "../stores/runtimeLayoutStore";
import { agentStore } from "../stores/agentStore";
import type { AgentState, Reliability } from "../stores/agentStore";
import { activeProjectSlug, projectBySlug, projectStore } from "../stores/projectStore";
import {
  clearTerminalClosing,
  closingTerminalIds,
  markTerminalClosing,
  terminalStore,
  type TerminalRecord,
} from "../stores/terminalStore";
import { AlertCircleIcon, CheckIcon, HARNESS_ICONS, LoaderIcon } from "./icons";
import { DoppelSessionMark, doppelAttribution, doppelItemForSessions } from "./doppel-session-mark";
import { Tooltip, TooltipContent, TooltipPortal, TooltipTrigger } from "./ui/tooltip";

// ── Relative timestamp helpers ────────────────────────────────────────────────

function relativeTime(ms: number): string {
  const s = (Date.now() - ms) / 1000;
  if (s < 60) return `${Math.floor(s)}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

// ── State priority tables ────────────────────────────────────────────────────

/** Default order — "what's actively moving" floats left. */
function workingPriority(state: AgentState | null): number {
  if (state === "working") return 0;
  if (state === "waiting") return 1;
  if (state === "errored") return 2;
  return 3; // idle / completed / null
}

// ── Cell-level state (resolved across all tabs of the cell) ──────────────────

function resolvedCellState(cell: PaneContent): AgentState | null {
  let best: AgentState | null = null;
  let bestP = Infinity;
  for (const tab of cell.tabs) {
    const s = tab.sessionId ? (agentStore.sessions[tab.sessionId]?.state ?? null) : null;
    const p = workingPriority(s);
    if (p < bestP) {
      best = s;
      bestP = p;
    }
  }
  return best;
}

/**
 * Reliability of the winning tab for this cell (the one that drove the
 * resolved state). Used by the Waiting-state badge to distinguish a
 * deterministic hook-driven wait from a silence-heuristic guess.
 */
function resolvedCellReliability(cell: PaneContent): Reliability | null {
  let bestP = Infinity;
  let reliability: Reliability | null = null;
  for (const tab of cell.tabs) {
    const session = tab.sessionId ? agentStore.sessions[tab.sessionId] : undefined;
    const s = session?.state ?? null;
    const p = workingPriority(s);
    if (p < bestP) {
      bestP = p;
      reliability = session?.reliability ?? null;
    }
  }
  return reliability;
}

const DOCK_TOOLTIP_CLASS =
  "w-[min(24rem,calc(100vw-1rem))] max-w-[calc(100vw-1rem)] overflow-hidden space-y-1 bg-surface-raised p-2 text-foreground ring-1 ring-border";

// ── Dock ──────────────────────────────────────────────────────────────────────

export interface DockProps {
  /** Off-tree minimized panes. The dock chip path used to filter the
   *  in-tree `RuntimeCell[]` by `minimizedPaneIds`; now that minimize
   *  removes the leaf from the BSP tree, those panes live exclusively in
   *  `runtimeLayoutStore.panes` and don't carry geometry — `PaneContent`
   *  is everything the dock needs. */
  minimizedPanes: readonly PaneContent[];
  /** Fires when user clicks a chip. The cell should be restored to the grid. */
  onRestore: (cellId: string) => void;
}

/**
 * Pure derivation of orphan terminal sessions for a given project. An "orphan"
 * is a backend-known tmux session that:
 *   • belongs to the active project, or to no project at all — the boot
 *     reconciler adopts a `raum-*` session that lost its `sessions.toml` row
 *     without one, and such a session shows in every project's dock (as its
 *     pane, once restored, shows in every project's grid), so it is always
 *     reachable and closable. A session of a project raum does not know (a
 *     removed project, a hand-edited config; `knownProjectSlugs`, once the
 *     project list has loaded) counts as one of no project
 *   • is **not** owned by any persisted layout tab or live layout terminal
 *   • is not being closed
 *
 * A `dead` session (its program exited, the tmux session still there) is an
 * orphan like any other: every live tmux session must stay visible and
 * closable. Its chip says it exited, or that it can be resumed when it is a
 * reboot ghost whose harness resumes its conversation
 * (`recoverable_after_reboot`); placing it shows the pane's exit overlay
 * (Recover / Relaunch / Close) or resumes it.
 *
 * Pulled out of the component so unit tests exercise it without rendering.
 */
export function selectOrphanRecords(
  slug: string | undefined,
  cells: ReadonlyArray<RuntimeCell>,
  byId: Readonly<Record<string, TerminalRecord>>,
  mountedLayoutSessionIds: ReadonlySet<string> = new Set(),
  closingSessionIds: ReadonlySet<string> = new Set(),
  knownProjectSlugs?: ReadonlySet<string>,
): TerminalRecord[] {
  const inLayout = new Set<string>(mountedLayoutSessionIds);
  for (const c of cells) {
    for (const t of c.tabs) {
      if (t.sessionId) inLayout.add(t.sessionId);
    }
  }
  const out: TerminalRecord[] = [];
  for (const r of Object.values(byId)) {
    const ownProject =
      r.project_slug && (!knownProjectSlugs || knownProjectSlugs.has(r.project_slug))
        ? r.project_slug
        : null;
    if (ownProject && ownProject !== slug) continue;
    if (inLayout.has(r.session_id)) continue;
    if (closingSessionIds.has(r.session_id)) continue;
    out.push(r);
  }
  // Most recently created sits left so the user's last-spawned orphan is
  // easiest to grab.
  out.sort((a, b) => b.created_unix - a.created_unix);
  return out;
}

export const Dock: Component<DockProps> = (props) => {
  // 1 Hz tick that drives the chips' "Xs ago" relative timestamps.
  // Scoped narrowly: only `DockChip.timestamp()` reads it. The cell-list
  // memos below intentionally do NOT depend on `tick` — otherwise the
  // dock would rebuild its array (and force `<For>` reconciliation) once
  // a second even when nothing actually changed in the layout.
  const [tick, setTick] = createSignal(0);
  onMount(() => {
    const id = setInterval(() => setTick((n) => n + 1), 1000);
    onCleanup(() => clearInterval(id));
  });

  const minimizedCells = createMemo(() => {
    const ids = minimizedPaneIds();
    // The caller hands us only the off-tree minimized panes; defensively
    // re-filter here so a stale prop snapshot never resurrects a chip after
    // its pane was restored or removed.
    const list = props.minimizedPanes.filter((p) => ids.has(p.id)).slice();
    // "What's actively moving" floats left.
    return list.sort(
      (a, b) => workingPriority(resolvedCellState(a)) - workingPriority(resolvedCellState(b)),
    );
  });

  // Orphan terminal sessions for the active project, and those of no project.
  // A tmux session that fell out of the layout should always stay reachable
  // until the user restores or kills it.
  const orphanRecords = createMemo<TerminalRecord[]>(() => {
    const slug = activeProjectSlug();
    const mountedLayoutSessionIds = new Set<string>();
    for (const terminal of listTerminals()) {
      if (terminal.paneId.startsWith("orphan:")) continue;
      if (terminal.sessionId) mountedLayoutSessionIds.add(terminal.sessionId);
    }
    // A layout pane whose surface is not mounted (a minimized pane that left
    // the tree, say) is not in the registry while its session stays in the
    // layout. The registry alone would then call that session an orphan and
    // show a second, "Recovered" chip next to the pane's own. Every session
    // bound to a tab of a layout pane has a home, mounted or not.
    for (const sessionId of placedSessionIds()) mountedLayoutSessionIds.add(sessionId);
    return selectOrphanRecords(
      slug,
      runtimeLayoutStore.cells,
      terminalStore.byId,
      mountedLayoutSessionIds,
      closingTerminalIds(),
      projectStore.loaded ? new Set(projectBySlug().keys()) : undefined,
    );
  });

  // Sessions Doppel started run in the background with no pane, so they
  // are orphans too — but not survivors of a restart. They sit with the
  // other chips, attributed; only the rest are grouped as "Recovered".
  const doppelOrphans = createMemo(() =>
    orphanRecords().filter((r) => doppelItemForSessions([r.session_id])),
  );
  const recoveredOrphans = createMemo(() =>
    orphanRecords().filter((r) => !doppelItemForSessions([r.session_id])),
  );

  return (
    <Show when={minimizedCells().length > 0 || orphanRecords().length > 0}>
      <div
        class="flex h-8 min-w-0 shrink-0 items-center gap-1.5 overflow-x-auto bg-canvas px-2"
        aria-label="Dock"
      >
        <For each={minimizedCells()}>
          {(cell) => <DockChip cell={cell} tick={tick()} onRestore={props.onRestore} />}
        </For>
        <For each={doppelOrphans()}>{(record) => <OrphanChip record={record} />}</For>
        <Show when={recoveredOrphans().length > 0}>
          {/* Set the recovered survivors visually apart from deliberately
              minimized chips: a thin divider (only when other chips
              precede them) plus a small "Recovered" group label so the run of
              dashed-warning chips reads as "these came back after a restart",
              not "you stashed these here". */}
          <Show when={minimizedCells().length + doppelOrphans().length > 0}>
            <span class="h-4 w-px shrink-0 bg-border" aria-hidden />
          </Show>
          <span
            class="shrink-0 select-none px-0.5 text-[9px] uppercase tracking-wide text-warning"
            aria-hidden
          >
            Recovered
          </span>
        </Show>
        <For each={recoveredOrphans()}>{(record) => <OrphanChip record={record} />}</For>
      </div>
    </Show>
  );
};

// ── DockChip ──────────────────────────────────────────────────────────────────

interface DockChipProps {
  cell: PaneContent;
  tick: number;
  onRestore: (cellId: string) => void;
}

const DockChip: Component<DockChipProps> = (props) => {
  const Icon = () => {
    const I = HARNESS_ICONS[props.cell.kind as keyof typeof HARNESS_ICONS];
    return I ? <I class="h-3 w-3 shrink-0" /> : null;
  };

  const state = () => resolvedCellState(props.cell);
  const reliability = () => resolvedCellReliability(props.cell);

  const snippet = () => props.cell.lastSnippet ?? "";
  const timestamp = () => {
    // `props.tick` is the 1 Hz wall-clock pulse from the parent dock.
    // Reading it here is the *only* way Solid knows to recompute the
    // "Xs ago" string each second — `relativeTime` returns a fresh value
    // for the same `lastActivityMs` because it diffs against `Date.now()`.
    void props.tick;
    return props.cell.lastActivityMs ? relativeTime(props.cell.lastActivityMs) : "";
  };

  const label = () => props.cell.title ?? props.cell.kind;
  const doppelItem = createMemo(() =>
    doppelItemForSessions(props.cell.tabs.map((t) => t.sessionId)),
  );

  const tabCount = () => props.cell.tabs.length;

  const tooltipSnippet = () => {
    const s = snippet();
    if (!s) return null;
    return s
      .split(" ↵ ")
      .map((line) => (
        <span class="block max-w-full truncate font-mono text-[10px] text-foreground">{line}</span>
      ));
  };

  return (
    <Tooltip openDelay={150} closeDelay={0} placement="top">
      <TooltipTrigger
        as="button"
        type="button"
        class="focus-ring flex h-6 max-w-56 shrink-0 cursor-pointer items-center gap-1.5 rounded-md bg-surface-raised px-2 text-[10px] text-muted-foreground transition-colors hover:bg-hover hover:text-foreground"
        onClick={() => props.onRestore(props.cell.id)}
        title={`Restore ${label()}`}
      >
        <Icon />
        <DoppelSessionMark item={doppelItem()} />
        <DockStateIndicator state={state()} reliability={reliability()} />
        <Show when={snippet()}>
          <span class="min-w-0 truncate font-mono text-[10px] text-foreground-subtle">
            {snippet()}
          </span>
        </Show>
        <Show when={!snippet()}>
          <span class="min-w-0 truncate text-[10px]">{label()}</span>
        </Show>
        <Show when={timestamp()}>
          <span class="ml-auto shrink-0 text-[9px] text-foreground-dim">{timestamp()}</span>
        </Show>
      </TooltipTrigger>
      <TooltipPortal>
        <TooltipContent class={DOCK_TOOLTIP_CLASS}>
          <div class="flex min-w-0 items-center gap-1.5">
            <Icon />
            <span class="min-w-0 flex-1 truncate font-medium">{label()}</span>
            <Show when={tabCount() > 1}>
              <span class="rounded bg-active px-1 text-[9px] text-foreground-subtle">
                {tabCount()} tabs
              </span>
            </Show>
            <DockStateLabel state={state()} />
          </div>
          <Show when={tooltipSnippet()}>
            <div class="mt-1 min-w-0 space-y-0.5 overflow-hidden border-t border-border pt-1">
              {tooltipSnippet()}
            </div>
          </Show>
          <Show when={doppelItem()}>
            {(item) => <p class="text-[9px] text-foreground-subtle">{doppelAttribution(item())}</p>}
          </Show>
          <Show when={timestamp()}>
            <p class="text-[9px] text-foreground-dim">{timestamp()}</p>
          </Show>
          <p class="text-[9px] text-foreground-dim">Click to restore</p>
        </TooltipContent>
      </TooltipPortal>
    </Tooltip>
  );
};

// ── OrphanChip ───────────────────────────────────────────────────────────────
//
// Renders a session (of the active project, or of none) that exists on the
// tmux socket but isn't mounted in any cell of the current runtime layout.
// Two affordances:
//
//   • Click body  → recover into the grid via `adoptOrphanSession`.
//                   `<TerminalPane>` reattaches via `terminal_reattach` on
//                   mount (a dead session's pane then shows its exit
//                   overlay, a reboot ghost resumes its harness).
//   • Click ×     → permanently kill the session via `terminal_kill`. The
//                   backend's `terminal-session-removed` event flows
//                   through `subscribeTerminalEvents` and the chip drops
//                   on its own — no local optimistic state.
//
// A dead session (its program exited) says so on the chip instead of a state:
// "resumable" for a reboot ghost that placing resumes, else "exited".

function shortSessionId(id: string): string {
  // Session ids look like `claude-code-1714235692-12`. Trim to a 6-char
  // suffix when there's no other label so the chip stays narrow but
  // distinguishable.
  if (id.length <= 6) return id;
  return id.slice(-6);
}

function orphanLabel(record: TerminalRecord): string {
  const kindLabel = kindDisplayLabel(record.kind as AgentKind);
  if (record.worktree_id) return `${kindLabel} · ${record.worktree_id}`;
  return `${kindLabel} · ${shortSessionId(record.session_id)}`;
}

interface OrphanChipProps {
  record: TerminalRecord;
}

const OrphanChip: Component<OrphanChipProps> = (props) => {
  const Icon = () => {
    const I = HARNESS_ICONS[props.record.kind as keyof typeof HARNESS_ICONS];
    return I ? <I class="h-3 w-3 shrink-0" /> : null;
  };

  const state = () => agentStore.sessions[props.record.session_id]?.state ?? null;
  const reliability = () => agentStore.sessions[props.record.session_id]?.reliability ?? null;
  const exited = (): boolean => props.record.dead === true;
  const deadLabel = (): string =>
    props.record.recoverable_after_reboot === true ? "resumable" : "exited";
  const doppelItem = createMemo(() => doppelItemForSessions([props.record.session_id]));

  const onAdopt = (): void => {
    const { session_id: sessionId, kind, project_slug: ownSlug } = props.record;
    // A session of a project raum does not know (removed, hand-edited) is
    // listed as one of no project (`selectOrphanRecords`), and is placed as
    // one: a pane bound to that project would be pruned out of every view,
    // and, counting as placed, out of the dock too — a live session nobody
    // could see or close.
    const known = !!ownSlug && (!projectStore.loaded || projectBySlug().has(ownSlug));
    const slug = known ? ownSlug : null;
    const worktreeId = known ? props.record.worktree_id : null;
    const newPaneId = adoptOrphanSession({
      sessionId,
      kind,
      projectSlug: slug ?? undefined,
      worktreeId: worktreeId ?? undefined,
    });
    if (!slug) {
      // Project-less shell: visible in every project's grid, so plain focus.
      setFocusedPaneId(newPaneId);
      return;
    }
    // The adopted pane carries the orphan's OWN project + worktree. Activate
    // both, otherwise the pane is immediately pruned out of the current scope
    // and focus lands on something invisible.
    activateView({
      projectSlug: slug,
      scope: worktreeId ? { mode: "worktree", path: worktreeId } : undefined,
      cellId: newPaneId,
      source: "dock",
    });
  };

  // Killing a recovered survivor is destructive and irreversible (the tmux
  // session — and any unsaved agent work in it — is gone). These chips look
  // tiny and sit right next to a restore target, so a single stray × click
  // shouldn't be enough. Require a two-step confirm: the first click *arms*
  // the kill (the × swaps to an unmistakable "Kill?" pill) and a second click
  // within the window actually kills. The arm self-disarms after a few seconds
  // so a chip never sits silently primed.
  const KILL_CONFIRM_WINDOW_MS = 3_000;
  const [armed, setArmed] = createSignal(false);
  let disarmTimer: ReturnType<typeof setTimeout> | undefined;
  const disarm = (): void => {
    if (disarmTimer !== undefined) {
      clearTimeout(disarmTimer);
      disarmTimer = undefined;
    }
    setArmed(false);
  };
  onCleanup(disarm);

  const performKill = (): void => {
    disarm();
    const sessionId = props.record.session_id;
    markTerminalClosing(sessionId);
    void invoke("terminal_kill", { sessionId }).catch((err: unknown) => {
      clearTerminalClosing(sessionId);
      // Non-fatal — the chip stays visible until the backend confirms
      // removal. Surface to the console so a CI bisect can find the
      // root cause if this ever starts failing silently.
      console.warn("[dock] terminal_kill failed", err);
    });
  };

  const onKill = (e: MouseEvent): void => {
    e.stopPropagation();
    if (armed()) {
      performKill();
      return;
    }
    // First click only arms — never kills outright.
    setArmed(true);
    if (disarmTimer !== undefined) clearTimeout(disarmTimer);
    disarmTimer = setTimeout(() => {
      disarmTimer = undefined;
      setArmed(false);
    }, KILL_CONFIRM_WINDOW_MS);
  };

  return (
    <Tooltip openDelay={150} closeDelay={0} placement="top">
      <TooltipTrigger
        as="div"
        // Dashed, warning-tinted ring marks these as recovered survivors, not
        // chips the user deliberately minimized (those carry a solid surface
        // and no border). Keep the same height/radius so the strip stays tidy.
        // A session Doppel started is no survivor: it gets the plain chip and
        // its attribution instead.
        class="group flex h-6 max-w-56 shrink-0 items-center rounded-md bg-surface-raised text-[10px] text-muted-foreground transition-colors hover:bg-hover hover:text-foreground"
        classList={{ "border border-dashed border-warning/50": !doppelItem() }}
        data-testid="dock-orphan-chip"
      >
        <button
          type="button"
          class="focus-ring flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 px-2"
          onClick={onAdopt}
          title="Restore to grid"
        >
          <Icon />
          <DoppelSessionMark item={doppelItem()} />
          <Show
            when={exited()}
            fallback={<DockStateIndicator state={state()} reliability={reliability()} />}
          >
            <span class="shrink-0 text-[9px] text-foreground-dim">{deadLabel()}</span>
          </Show>
          <span class="min-w-0 truncate text-[10px]">{orphanLabel(props.record)}</span>
        </button>
        <Show
          when={armed()}
          fallback={
            <button
              type="button"
              aria-label={`Close ${orphanLabel(props.record)}`}
              class="focus-ring mr-1 flex h-4 w-4 shrink-0 items-center justify-center rounded text-[12px] leading-none text-foreground-dim opacity-0 transition-opacity hover:bg-active hover:text-foreground group-hover:opacity-100 focus-visible:opacity-100"
              onClick={onKill}
            >
              ×
            </button>
          }
        >
          {/* Armed state: an unmistakable destructive affordance. A second
              click here kills; clicking the chip body (restore) or letting the
              window lapse cancels. */}
          <button
            type="button"
            aria-label={`Confirm kill ${orphanLabel(props.record)}`}
            class="focus-ring mr-1 flex h-4 shrink-0 items-center justify-center rounded bg-destructive px-1 text-[9px] font-medium uppercase leading-none tracking-wide text-background"
            onClick={onKill}
          >
            Kill?
          </button>
        </Show>
      </TooltipTrigger>
      <TooltipPortal>
        <TooltipContent class={DOCK_TOOLTIP_CLASS}>
          <div class="flex min-w-0 items-center gap-1.5">
            <Icon />
            <span class="min-w-0 flex-1 truncate font-medium">
              {orphanLabel(props.record)} — {doppelItem() ? "in the background" : "recovered"}, not
              in grid
            </span>
            <Show when={exited()} fallback={<DockStateLabel state={state()} />}>
              <span class="ml-auto text-[9px] uppercase tracking-wide text-foreground-subtle">
                {deadLabel()}
              </span>
            </Show>
          </div>
          <Show when={doppelItem()}>
            {(item) => <p class="text-[9px] text-foreground-subtle">{doppelAttribution(item())}</p>}
          </Show>
          <p class="text-[9px] text-foreground-dim">
            Click to restore into the grid; × then confirm to kill
          </p>
        </TooltipContent>
      </TooltipPortal>
    </Tooltip>
  );
};

// ── State badge (compact dot in chip) ────────────────────────────────────────

function DockStateIndicator(props: { state: AgentState | null; reliability: Reliability | null }) {
  // Waiting-state reliability ring (per-harness notification plan, Phase 1):
  //   • Heuristic (silence fallback)        → dotted ring
  //   • Deterministic / event-driven / null → solid ring (fallback)
  // The ring is a tiny visual cue around the exclamation icon; it stays
  // invisible outside the Waiting state.
  const waitingRingClass = () => {
    if (props.reliability === "heuristic") {
      return "rounded-full ring-1 ring-dotted ring-amber-500/70";
    }
    return "rounded-full ring-1 ring-amber-400/70";
  };
  const waitingTitle = () => {
    switch (props.reliability) {
      case "heuristic":
        return "Waiting (silence heuristic)";
      case "event-driven":
        return "Waiting (event stream)";
      case "deterministic":
      default:
        return "Waiting";
    }
  };
  return (
    <span class="flex shrink-0 items-center">
      <Show when={props.state === "working"}>
        <LoaderIcon class="h-3 w-3 animate-spin text-success" />
      </Show>
      <Show when={props.state === "waiting"}>
        <span class={waitingRingClass()} title={waitingTitle()} aria-label={waitingTitle()}>
          <AlertCircleIcon class="h-3 w-3 text-warning" />
        </span>
      </Show>
      <Show when={props.state === "errored"}>
        <AlertCircleIcon class="h-3 w-3 text-destructive" />
      </Show>
      <Show when={props.state === "idle" || props.state === "completed" || props.state === null}>
        <CheckIcon class="h-3 w-3 text-foreground-dim" />
      </Show>
    </span>
  );
}

// ── State label (verbose, used in tooltip) ────────────────────────────────────

function DockStateLabel(props: { state: AgentState | null }) {
  const label = () => {
    switch (props.state) {
      case "working":
        return { text: "working", cls: "text-success" };
      case "waiting":
        return { text: "needs input", cls: "text-warning" };
      case "errored":
        return { text: "errored", cls: "text-destructive" };
      case "completed":
        return { text: "done", cls: "text-info" };
      default:
        return { text: "idle", cls: "text-foreground-subtle" };
    }
  };
  return (
    <span class={`ml-auto text-[9px] uppercase tracking-wide ${label().cls}`}>{label().text}</span>
  );
}
