/**
 * Review gate store — the frontend mirror of `review_gate.rs`.
 *
 * The backend runs the gate on its own the moment a worktree's branch gets a
 * pull request; nothing here starts a review. This store only reflects it:
 * one record per worktree path, pushed by `github-review-gate-changed`, plus
 * whether the gate is switched on at all. The GitHub tab renders the record
 * and the merge button asks `gateBlocker` whether it may be pressed. The
 * backend enforces the same answer in `github_pr_merge`, so this is a
 * courtesy to the user, not the lock.
 */

import { createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import {
  GITHUB_COMMANDS,
  type CheckBucket,
  type GateSnapshot,
  type GateStatus,
  type GithubReviewGateChangedPayload,
  type PullRequest,
  type ReviewGate,
  type ReviewerStatus,
} from "../lib/githubTypes";

const [gateActive, setGateActive] = createSignal(false);
const [gateByPath, setGateByPath] = createSignal<Record<string, ReviewGate | undefined>>({});

/** True when the gate is switched on and has a reviewer to run. */
export { gateActive };

export function gateForPath(path: string): ReviewGate | undefined {
  return gateByPath()[path];
}

/** Exported for tests; production goes through the Tauri event. */
export function applyGateChanged(payload: GithubReviewGateChangedPayload): void {
  setGateByPath((prev) => ({ ...prev, [payload.path]: payload.gate ?? undefined }));
}

/** Exported for tests; production goes through `refreshReviewGates`. */
export function applyGateSnapshot(snapshot: GateSnapshot): void {
  setGateActive(snapshot.active);
  const next: Record<string, ReviewGate | undefined> = {};
  for (const gate of snapshot.gates) next[gate.path] = gate;
  setGateByPath(next);
}

/** Re-read every record and the on/off state — on launch and after the
 *  settings change, which is the only thing that flips `active`. */
export async function refreshReviewGates(): Promise<void> {
  try {
    applyGateSnapshot(await invoke<GateSnapshot>(GITHUB_COMMANDS.gateList));
  } catch {
    // No Tauri host (tests) or an older backend: nothing is gated.
  }
}

export async function subscribeReviewGateEvents(): Promise<UnlistenFn> {
  const unlisten = await listen<GithubReviewGateChangedPayload>(
    "github-review-gate-changed",
    (ev) => applyGateChanged(ev.payload),
  );
  void refreshReviewGates();
  return unlisten;
}

export function rerunGate(path: string): Promise<void> {
  return invoke<void>(GITHUB_COMMANDS.gateRerun, { path });
}

export function skipGate(path: string): Promise<void> {
  return invoke<void>(GITHUB_COMMANDS.gateSkip, { path });
}

export function gateLog(path: string, reviewerId: string): Promise<string> {
  return invoke<string>(GITHUB_COMMANDS.gateLog, { path, reviewerId });
}

/* ---------- derived ---------- */

const BLOCKING: ReadonlySet<GateStatus> = new Set<GateStatus>(["running", "failed", "error"]);

/**
 * Why `pr` may not merge yet, or null when the gate has no objection. Mirrors
 * `ReviewGateService::merge_blocker`: an open PR the gate has not looked at
 * yet is blocked too — "only mergeable afterwards" includes the seconds
 * before the first run starts. Drafts are not reviewed and cannot merge
 * anyway, so they are left to GitHub's own draft state.
 */
export function gateBlocker(pr: PullRequest, gate: ReviewGate | undefined): string | null {
  if (!gateActive() || pr.state !== "OPEN" || pr.isDraft) return null;
  if (!gate) return "The review gate has not run for this pull request yet.";
  if (!BLOCKING.has(gate.status)) return null;
  if (gate.status === "running") return "The review gate is still running.";
  const names = gate.reviewers
    .filter((r) => r.status === (gate.status === "failed" ? "failed" : "error"))
    .map((r) => r.label)
    .join(", ");
  return gate.status === "failed"
    ? `The review gate asks for changes${names ? `: ${names}` : ""}.`
    : `The review gate did not finish${names ? `: ${names}` : ""}.`;
}

/** The single dot colour for a gate, in the vocabulary of the checks. */
export function gateBucket(gate: ReviewGate | undefined): CheckBucket {
  if (!gate) return "pending";
  switch (gate.status) {
    case "running":
      return "pending";
    case "passed":
      return "pass";
    case "failed":
    case "error":
      return "fail";
    default:
      return "skipped";
  }
}

export function reviewerBucket(status: ReviewerStatus): CheckBucket {
  if (status === "passed") return "pass";
  if (status === "failed" || status === "error") return "fail";
  if (status === "running") return "pending";
  return "skipped";
}

/** Short token for the status line and the long form for its tooltip. */
export function gateLabel(gate: ReviewGate | undefined): { short: string; label: string } {
  if (!gate) return { short: "queued", label: "Waiting for the review gate to start" };
  const done = gate.reviewers.filter((r) => r.status !== "queued" && r.status !== "running").length;
  switch (gate.status) {
    case "running":
      return {
        short: `${done}/${gate.reviewers.length}`,
        label: `Reviewing · ${done} of ${gate.reviewers.length} done`,
      };
    case "passed":
      return { short: "passed", label: "Every reviewer passed" };
    case "failed":
      return { short: "changes", label: "A reviewer asks for changes" };
    case "error":
      return { short: "error", label: "A reviewer did not finish" };
    case "overridden":
      return { short: "skipped", label: "Skipped by you" };
    case "exempt":
      return { short: "exempt", label: "Opened before the gate was enabled" };
  }
}

/** Test-only: drop every record so suites don't leak into one another. */
export function __resetReviewGateStoreForTests(): void {
  setGateActive(false);
  setGateByPath({});
}
