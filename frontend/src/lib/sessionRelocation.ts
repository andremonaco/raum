/**
 * A harness that starts in the project root and then moves into a worktree
 * (Claude Code's `EnterWorktree`, `raum worktree create`, a persistent `cd`)
 * takes its pane along. The backend detects the move and rebinds the session
 * (`commands::terminal::relocate`); this module applies it to the layout.
 *
 * The view follows only when the user was looking at that very session —
 * focused pane, active tab, active project — and the sidebar is pinned to a
 * worktree the pane just left. Otherwise the pane quietly changes worktree:
 * yanking the scope away from whatever else the user is doing would be worse
 * than the pane showing up under its new worktree row.
 */

import { untrack } from "solid-js";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import { activateView } from "./viewActivation";
import { activeProjectSlug } from "../stores/projectStore";
import {
  focusedPaneId,
  relocateSessionPane,
  runtimeLayoutStore,
} from "../stores/runtimeLayoutStore";
import { getWorktreeScope, refreshWorktreeList } from "../stores/worktreeStore";

const TERMINAL_SESSION_RELOCATED_EVENT = "terminal-session-relocated";

export interface SessionRelocated {
  sessionId: string;
  projectSlug: string;
  worktreeId: string;
  previousWorktreeId: string | null;
}

/** Is `sessionId` the active tab of the focused pane of the active project? */
function isWatching(sessionId: string, projectSlug: string): string | null {
  if (activeProjectSlug() !== projectSlug) return null;
  const paneId = focusedPaneId();
  const pane = paneId ? runtimeLayoutStore.panes[paneId] : undefined;
  if (!pane) return null;
  const active = pane.tabs.find((tab) => tab.id === pane.activeTabId);
  return active?.sessionId === sessionId ? pane.id : null;
}

export function applySessionRelocation(ev: SessionRelocated): void {
  const { sessionId, projectSlug, worktreeId } = ev;
  if (!sessionId || !projectSlug || !worktreeId) return;
  untrack(() => {
    // Decide before mutating: relocating can split the tab into a new pane.
    const watchedPaneId = isWatching(sessionId, projectSlug);
    const scope = getWorktreeScope(projectSlug);

    const paneId = relocateSessionPane(sessionId, worktreeId);
    // The worktree may be brand new (the agent just created it) — list it so
    // the sidebar row and the pane's branch label resolve.
    void refreshWorktreeList(projectSlug);
    if (!paneId || !watchedPaneId) return;

    const leftScope = scope.mode === "worktree" && scope.path !== worktreeId;
    if (!leftScope && paneId === watchedPaneId) return;
    activateView({
      projectSlug,
      ...(leftScope ? { scope: { mode: "worktree" as const, path: worktreeId } } : {}),
      sessionId,
      source: "native",
    });
  });
}

export async function subscribeSessionRelocation(): Promise<UnlistenFn> {
  return listen<SessionRelocated>(TERMINAL_SESSION_RELOCATED_EVENT, (ev) => {
    applySessionRelocation(ev.payload);
  });
}
