/**
 * Review gate store — the frontend mirror of `review_gate.rs`.
 *
 * The backend runs the gate on its own the moment a worktree's branch gets a
 * pull request; nothing here starts a review. This store only reflects it:
 * the records, filed by key (one worktree path can hold records of several
 * pull requests — the main checkout switches branches) and pushed by
 * `github-review-gate-changed`, plus whether the gate is switched on at all. The GitHub tab renders the record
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
const [rerunOnPush, setRerunOnPush] = createSignal(true);
const [gateByKey, setGateByKey] = createSignal<Record<string, ReviewGate>>({});

/** True when the gate is switched on and has a reviewer to run. */
export { gateActive };

/**
 * The gate record of the pull request on `path`: of PR `number` when given
 * (a path can hold records of several), otherwise the newest.
 */
export function gateForPath(path: string, number?: number): ReviewGate | undefined {
  let found: ReviewGate | undefined;
  for (const gate of Object.values(gateByKey())) {
    if (gate.path !== path || (number !== undefined && gate.number !== number)) continue;
    if (!found || gate.startedAt > found.startedAt) found = gate;
  }
  return found;
}

/** Exported for tests; production goes through the Tauri event. */
export function applyGateChanged(payload: GithubReviewGateChangedPayload): void {
  setGateByKey((prev) => {
    const next = { ...prev };
    if (payload.gate) next[payload.key] = payload.gate;
    else delete next[payload.key];
    return next;
  });
}

/** Exported for tests; production goes through `refreshReviewGates`. */
export function applyGateSnapshot(snapshot: GateSnapshot): void {
  setGateActive(snapshot.active);
  setRerunOnPush(snapshot.rerunOnPush);
  const next: Record<string, ReviewGate> = {};
  for (const gate of snapshot.gates) next[gate.key] = gate;
  setGateByKey(next);
}

/**
 * `gate` if it answers for `pr` as it stands: the same pull request, and —
 * while new commits are reviewed again — a head the gate was given or pushed
 * itself. A verdict about the previous head says nothing about a push the
 * gate has not picked up yet. Mirrors `worktree_merge_blocker`.
 */
export function gateForPr(pr: PullRequest, gate: ReviewGate | undefined): ReviewGate | undefined {
  if (!gate || gate.number !== pr.number) return undefined;
  if (!rerunOnPush() || gate.status === "running" || gate.status === "exempt") return gate;
  const head = pr.headRefOid;
  if (!head || head === gate.headSha || head === gate.reviewedSha) return gate;
  return undefined;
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

export function gateLog(path: string, reviewerId: string, number?: number): Promise<string> {
  return invoke<string>(GITHUB_COMMANDS.gateLog, { path, reviewerId, number });
}

/* ---------- derived ---------- */

const BLOCKING: ReadonlySet<GateStatus> = new Set<GateStatus>(["running", "failed", "error"]);

/**
 * Why `pr` may not merge yet, or null when the gate has no objection. Mirrors
 * `ReviewGateService::merge_gate`: an open PR the gate has not looked at
 * yet is blocked too — "only mergeable afterwards" includes the seconds
 * before the first run starts. Drafts are not reviewed and cannot merge
 * anyway, so they are left to GitHub's own draft state.
 */
export function gateBlocker(pr: PullRequest, record: ReviewGate | undefined): string | null {
  if (!gateActive() || pr.state !== "OPEN" || pr.isDraft) return null;
  const gate = gateForPr(pr, record);
  if (!gate) {
    return record?.number === pr.number
      ? "The review gate has not reviewed the latest commit yet."
      : "The review gate has not run for this pull request yet.";
  }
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
  setRerunOnPush(true);
  setGateByKey({});
}
