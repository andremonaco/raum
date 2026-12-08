import { invoke } from "@tauri-apps/api/core";

import { type AgentKind } from "../../lib/agentKind";
import {
  clearTabReviewPending,
  runtimeLayoutStore,
  setActiveTabId,
  spawnReviewerPane,
  tabPendingReviewOf,
} from "../../stores/runtimeLayoutStore";
import {
  clearReviewPicker,
  currentGeneration,
  setReviewPickerPending,
  type PendingReviewPicker,
} from "./review-picker-store";
import { type ReviewSpawnPayload } from "./types";

export type { ReviewSpawnPayload } from "./types";

export function activeSessionForCell(cellId: string): string | undefined {
  const pane = runtimeLayoutStore.panes[cellId];
  if (!pane) return undefined;
  return pane.tabs.find((t) => t.id === pane.activeTabId)?.sessionId;
}

/**
 * The session a review of pane `cellId` reviews — its tab `tabId`, by default
 * the active one — or null when there is nothing to review: the pane is a
 * shell (or empty) or the tab has no session yet.
 */
export function reviewTarget(
  cellId: string,
  tabId?: string,
): { sessionId: string; kind: AgentKind } | null {
  const pane = runtimeLayoutStore.panes[cellId];
  if (!pane || pane.kind === "shell" || pane.kind === "empty") return null;
  const tab = pane.tabs.find((t) => t.id === (tabId ?? pane.activeTabId));
  if (!tab?.sessionId) return null;
  return { sessionId: tab.sessionId, kind: pane.kind };
}

/**
 * Start a cross-harness review of the session in pane `cellId` (tab `tabId`,
 * else the active tab): open the review picker over that pane. A tab that is
 * not the active one becomes active, so the pane shows what is reviewed. The
 * picker chooses the reviewer's harness and model; confirming it calls
 * `spawnReview`, which spawns the reviewer as a new pane next to this one.
 * Returns false, opening nothing, when there is nothing to review.
 */
export function startReview(cellId: string, tabId?: string): boolean {
  const target = reviewTarget(cellId, tabId);
  if (!target) return false;
  if (tabId !== undefined && runtimeLayoutStore.panes[cellId]?.activeTabId !== tabId) {
    setActiveTabId(cellId, tabId);
  }
  setReviewPickerPending({
    cellId,
    reviewedSessionId: target.sessionId,
    reviewedKind: target.kind,
  });
  return true;
}

/** What the picker chose for the reviewer. No `modelOverride`: the harness's
 *  default configuration. */
export interface ReviewerChoice {
  kind: AgentKind;
  modelOverride?: { model: string; effort?: string };
}

/**
 * Spawn the reviewer `picker` asked for. The backend renders the brief for the
 * reviewed session (`prepare_review`: the session log and what changed in its
 * worktree), then a new reviewer pane splits off next to the reviewed one
 * (`spawnReviewerPane`), in the reviewed session's project and worktree. Its
 * tab carries the brief, the chosen model and `pendingReviewOf`, so
 * `consumeReviewSpawn` links reviewer and reviewed once the reviewer has
 * spawned. Closes the picker.
 *
 * Resolves to an error message when the brief could not be prepared (the
 * picker stays open), else null. A picker dismissed or replaced while the
 * brief was being prepared spawns nothing.
 */
export async function spawnReview(
  picker: PendingReviewPicker,
  choice: ReviewerChoice,
): Promise<string | null> {
  const generation = currentGeneration();
  let brief: ReviewSpawnPayload;
  try {
    brief = await invoke<ReviewSpawnPayload>("prepare_review", {
      args: { reviewedSessionId: picker.reviewedSessionId, reviewerKind: choice.kind },
    });
  } catch (e) {
    console.warn("[review] prepare_review failed", e);
    return typeof e === "string" && e !== "" ? e : "Could not prepare the review.";
  }
  if (generation !== currentGeneration()) {
    console.debug("[review] dropping stale prepare_review response (picker dismissed)");
    return null;
  }
  if (!runtimeLayoutStore.panes[picker.cellId]) {
    console.warn("[review] reviewed pane went away before the reviewer could spawn");
    clearReviewPicker();
    return null;
  }
  spawnReviewerPane(picker.cellId, {
    kind: choice.kind,
    projectSlug: brief.projectSlug,
    worktreeId: brief.worktreeId ?? undefined,
    initialPrompt: brief.initialPrompt,
    reviewedSessionId: picker.reviewedSessionId,
    modelOverride: choice.modelOverride,
  });
  clearReviewPicker();
  return null;
}

/**
 * Called from `<TerminalPane>`'s `onSpawned` callback. If the tab was
 * created as a reviewer pane (has `pendingReviewOf`), tells the backend to
 * record the link and clears the pending fields so a later respawn doesn't
 * re-link.
 */
export function consumeReviewSpawn(
  cellId: string | undefined,
  tabId: string | undefined,
  newSessionId: string,
): void {
  if (!cellId || !tabId) return;
  const reviewedSessionId = tabPendingReviewOf(cellId, tabId);
  if (!reviewedSessionId) {
    console.debug("[review] consumeReviewSpawn: no pendingReviewOf on tab", {
      cellId,
      tabId,
      newSessionId,
    });
    return;
  }
  console.info("[review] recording link", {
    reviewerSessionId: newSessionId,
    reviewedSessionId,
  });
  void invoke("record_review_link", {
    args: {
      reviewerSessionId: newSessionId,
      reviewedSessionId,
    },
  }).catch((e: unknown) => {
    console.warn("[review] record_review_link failed", e);
  });
  clearTabReviewPending(cellId, tabId);
}
