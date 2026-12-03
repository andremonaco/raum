/**
 * The sessions of one worktree, nested under its row in the sidebar tree.
 *
 * One row per terminal tab that lives in this worktree: monochrome harness
 * icon, the pane tab's label minus what the tree already says (the worktree,
 * the project), and the session's live state (working marks, a waiting mark,
 * an unread-completed mark). Clicking a row focuses that pane and tab. The row
 * of the focused tab is marked so the tree mirrors the grid.
 *
 * Reads the layout (`runtimeLayoutStore.panes`) rather than the terminal list
 * so the order and labels match the pane tabs exactly.
 */

import { Component, For, Show, createMemo } from "solid-js";

import { kindDisplayLabel } from "../../lib/agentKind";
import { resolveDisplayedTabLabel } from "../../lib/terminalTabLabel";
import { activateView } from "../../lib/viewActivation";
import { agentStore, isAcknowledgedReactive } from "../../stores/agentStore";
import { focusedPaneId, runtimeLayoutStore } from "../../stores/runtimeLayoutStore";
import { terminalStore } from "../../stores/terminalStore";
import { projectStore } from "../../stores/projectStore";
import {
  ALL_WORKTREES_SCOPE,
  activeWorktreeStore,
  worktreesByProject,
} from "../../stores/worktreeStore";
import type { AgentKind } from "../../lib/agentKind";
import { HARNESS_ICONS } from "../icons";
import { Hint } from "../ui/hint";

export interface SessionRow {
  sessionId: string;
  kind: AgentKind;
  label: string;
  focused: boolean;
}

/** Every tab with a live session whose worktree is `worktreePath`. */
export function sessionRowsForWorktree(worktreePath: string): SessionRow[] {
  const rows: SessionRow[] = [];
  const focusedId = focusedPaneId();
  for (const pane of Object.values(runtimeLayoutStore.panes)) {
    for (const tab of pane.tabs) {
      const sessionId = tab.sessionId;
      if (!sessionId) continue;
      const record = terminalStore.byId[sessionId];
      const worktreeId = record?.worktree_id ?? tab.worktreeId ?? pane.worktreeId;
      if (worktreeId !== worktreePath) continue;
      const kind: AgentKind = record?.kind ?? (pane.kind === "empty" ? "shell" : pane.kind);
      rows.push({
        sessionId,
        kind,
        label: resolveDisplayedTabLabel(tab) ?? kindDisplayLabel(kind),
        focused: pane.id === focusedId && pane.activeTabId === tab.id,
      });
    }
  }
  return rows;
}

/**
 * A pane tab's label, trimmed for the tree. The row sits under its worktree in
 * its project's sidebar, so label parts that only repeat one of `redundant`
 * (worktree folder, branch, project) are dropped, as is a harness's leading
 * status glyph — the row has its own state mark. A label left with nothing
 * falls back to the harness name.
 */
export function sidebarSessionLabel(
  label: string,
  kind: AgentKind,
  redundant: readonly string[],
): string {
  const skip = new Set(redundant.map((r) => r.trim().toLowerCase()).filter((r) => r.length > 0));
  const parts = label
    .replace(/^\p{So}\s+/u, "")
    .split(" \u00b7 ")
    .map((part) => part.trim())
    .filter((part) => part.length > 0 && !skip.has(part.toLowerCase()));
  return parts.length > 0 ? parts.join(" \u00b7 ") : kindDisplayLabel(kind);
}

export const SessionRows: Component<{ projectSlug: string; worktreePath: string }> = (props) => {
  const rows = createMemo(() => sessionRowsForWorktree(props.worktreePath));

  // Everything the tree already shows for this row's place in it.
  const redundant = createMemo(() => {
    const slug = props.projectSlug;
    const project = projectStore.items.find((p) => p.slug === slug);
    const branch = worktreesByProject()[slug]?.find((wt) => wt.path === props.worktreePath)?.branch;
    const folder = props.worktreePath.split("/").pop() ?? "";
    const names = [slug, project?.name ?? "", folder];
    if (branch) names.push(branch, `${slug}/${branch}`);
    return names;
  });

  const focusSession = (sessionId: string) => {
    // Under All Worktrees the pane is already on screen, so the scope stays.
    // Under another worktree's scope the pane is pruned from the grid, so the
    // click has to bring its worktree in first.
    const scope = activeWorktreeStore.byProject[props.projectSlug] ?? ALL_WORKTREES_SCOPE;
    activateView({
      projectSlug: props.projectSlug,
      scope: scope.mode === "all" ? undefined : { mode: "worktree", path: props.worktreePath },
      sessionId,
      source: "mouse",
    });
  };

  return (
    <Show when={rows().length > 0}>
      {/* A rule drops from the worktree's branch mark (its centre, 15px in)
          down the side of its sessions, so they read as hanging off it. */}
      <ul
        class="mt-[3px] ml-[14px] flex flex-col gap-px border-l border-border pl-1.5"
        aria-label="Sessions"
      >
        <For each={rows()}>
          {(row) => {
            const state = () => agentStore.sessions[row.sessionId]?.state ?? null;
            const unread = () => state() === "completed" && !isAcknowledgedReactive(row.sessionId);
            const Icon = HARNESS_ICONS[row.kind as keyof typeof HARNESS_ICONS];
            return (
              <li>
                <button
                  type="button"
                  class="focus-ring flex h-[26px] w-full min-w-0 items-center gap-2 rounded-lg px-2 text-left text-[11px] transition-colors duration-150"
                  classList={{
                    "bg-selected text-foreground": row.focused,
                    "text-foreground-dim hover:bg-hover hover:text-foreground": !row.focused,
                  }}
                  aria-current={row.focused ? "true" : undefined}
                  data-testid={`sidebar-session-${row.sessionId}`}
                  onClick={() => focusSession(row.sessionId)}
                >
                  <Show when={Icon}>
                    <Icon mono class="size-3.5 shrink-0" />
                  </Show>
                  <span class="min-w-0 flex-1 truncate">
                    {sidebarSessionLabel(row.label, row.kind, redundant())}
                  </span>
                  <Show when={state() === "working"}>
                    <Hint label="Working">
                      <span class="tab-working-dots is-square" role="status" aria-label="Working">
                        <i />
                        <i />
                        <i />
                      </span>
                    </Hint>
                  </Show>
                  <Show when={state() === "waiting"}>
                    <Hint label="Waiting for your input" class="flex shrink-0">
                      <span
                        class="size-1.5 animate-pulse rounded-[2px] bg-warning"
                        role="status"
                        aria-label="Waiting for input"
                      />
                    </Hint>
                  </Show>
                  <Show when={unread()}>
                    <Hint label="Finished — not looked at yet" class="flex shrink-0">
                      <span
                        class="size-1.5 rounded-[2px] bg-success"
                        role="status"
                        aria-label="Finished"
                      />
                    </Hint>
                  </Show>
                </button>
              </li>
            );
          }}
        </For>
      </ul>
    </Show>
  );
};
