/**
 * reviewGateStore — the frontend's read of the review gate: which pull
 * requests are blocked, and how a gate is summarised on one line.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
const handlers = new Map<string, (ev: { payload: unknown }) => void>();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, handler: (ev: { payload: unknown }) => void) => {
    handlers.set(name, handler);
    return () => handlers.delete(name);
  }),
}));

import {
  __resetReviewGateStoreForTests,
  applyGateSnapshot,
  gateActive,
  gateBlocker,
  gateBucket,
  gateForPath,
  gateLabel,
  subscribeReviewGateEvents,
} from "./reviewGateStore";
import type { GateStatus, PullRequest, ReviewGate, ReviewerStatus } from "../lib/githubTypes";

const PATH = "/wt/feat";

const pr = (over: Partial<PullRequest> = {}): PullRequest => ({
  number: 42,
  title: "Add the thing",
  url: "https://github.com/o/r/pull/42",
  state: "OPEN",
  isDraft: false,
  author: "andre",
  baseRefName: "main",
  headRefName: "feat/x",
  headRefOid: "abc123",
  reviewDecision: null,
  mergeable: "MERGEABLE",
  mergeStateStatus: "CLEAN",
  checks: [],
  checksSummary: { total: 0, pass: 0, fail: 0, pending: 0, skipped: 0 },
  rollup: "pass",
  commitCount: 3,
  updatedAt: "2026-09-16T12:00:00Z",
  ...over,
});

const gate = (
  status: GateStatus,
  reviewers: ReviewerStatus[] = ["passed", "passed"],
): ReviewGate => ({
  key: "github.com/o/r#42",
  number: 42,
  path: PATH,
  status,
  headSha: "abc123",
  reviewedSha: null,
  startedAt: 1,
  finishedAt: status === "running" ? null : 2,
  reviewers: reviewers.map((s, i) => ({
    id: `r${i}`,
    label: i === 0 ? "Ship · Claude Code" : "Second opinion · Codex",
    harness: i === 0 ? "claude-code" : "codex",
    status: s,
    startedAt: 1,
    finishedAt: 2,
    detail: null,
    logPath: `/logs/r${i}.log`,
  })),
});

beforeEach(() => {
  __resetReviewGateStoreForTests();
  invokeMock.mockReset();
  handlers.clear();
});

describe("gateBlocker", () => {
  it("objects to nothing while the gate is switched off", () => {
    expect(gateBlocker(pr(), undefined)).toBeNull();
    expect(gateBlocker(pr(), gate("failed", ["failed"]))).toBeNull();
  });

  it("blocks an open pull request the gate has not looked at yet", () => {
    applyGateSnapshot({ active: true, gates: [] });
    expect(gateBlocker(pr(), undefined)).toMatch(/has not run/);
  });

  it("blocks while running, failed or unfinished — and names who objected", () => {
    applyGateSnapshot({ active: true, gates: [] });
    expect(gateBlocker(pr(), gate("running", ["passed", "running"]))).toMatch(/still running/);
    expect(gateBlocker(pr(), gate("failed", ["passed", "failed"]))).toBe(
      "The review gate asks for changes: Second opinion · Codex.",
    );
    expect(gateBlocker(pr(), gate("error", ["error", "passed"]))).toBe(
      "The review gate did not finish: Ship · Claude Code.",
    );
  });

  it("lets passed, skipped and exempt pull requests through", () => {
    applyGateSnapshot({ active: true, gates: [] });
    for (const status of ["passed", "overridden", "exempt"] as const) {
      expect(gateBlocker(pr(), gate(status))).toBeNull();
    }
  });

  it("leaves drafts and closed pull requests to GitHub", () => {
    applyGateSnapshot({ active: true, gates: [] });
    expect(gateBlocker(pr({ isDraft: true }), undefined)).toBeNull();
    expect(gateBlocker(pr({ state: "MERGED" }), undefined)).toBeNull();
  });
});

describe("summaries", () => {
  it("counts finished reviewers while a run is in flight", () => {
    const running = gate("running", ["passed", "running"]);
    expect(gateLabel(running).short).toBe("1/2");
    expect(gateBucket(running)).toBe("pending");
  });

  it("maps every settled state onto a dot", () => {
    expect(gateBucket(undefined)).toBe("pending");
    expect(gateBucket(gate("passed"))).toBe("pass");
    expect(gateBucket(gate("failed"))).toBe("fail");
    expect(gateBucket(gate("error"))).toBe("fail");
    expect(gateBucket(gate("overridden"))).toBe("skipped");
    expect(gateBucket(gate("exempt"))).toBe("skipped");
  });
});

describe("events", () => {
  it("seeds from the snapshot, then follows per-path changes", async () => {
    invokeMock.mockResolvedValue({ active: true, gates: [gate("running", ["running"])] });
    await subscribeReviewGateEvents();
    await Promise.resolve();
    await Promise.resolve();
    expect(invokeMock).toHaveBeenCalledWith("review_gate_list");
    expect(gateActive()).toBe(true);
    expect(gateForPath(PATH)?.status).toBe("running");

    const emit = handlers.get("github-review-gate-changed");
    emit?.({ payload: { path: PATH, gate: gate("passed") } });
    expect(gateForPath(PATH)?.status).toBe("passed");

    // The pull request merged: the backend forgets the record.
    emit?.({ payload: { path: PATH, gate: null } });
    expect(gateForPath(PATH)).toBeUndefined();
  });
});
