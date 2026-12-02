/**
 * The History tab follows the worktree's live status: a status push while the
 * tab is visible re-checks the head commit, so a commit made in a pane shows
 * up without leaving the tab — coalesced, and never while hidden.
 */
import { cleanup, render, screen } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

import { HistoryView } from "./history-view";
import type { CommitInfo } from "./git-commands";
import {
  EMPTY_WORKTREE_STATUS,
  type Worktree,
  type WorktreeStatus,
} from "../../stores/worktreeStore";

const WT: Worktree = {
  branch: "feat/x",
  path: "/wt/a",
  head: "c1",
  locked: false,
  detached: false,
  upstream: "origin/main",
  baseBranch: "main",
};

const commit = (hash: string, subject: string): CommitInfo => ({
  hash,
  shortHash: hash.slice(0, 7),
  author: "andre",
  timestamp: Math.floor(Date.now() / 1000),
  subject,
  unpushed: true,
});

const C1 = commit("c1", "feat: first");
const C2 = commit("c2", "fix: second");

/** What `git_log` answers right now (newest first). */
let log: CommitInfo[] = [];
const logCalls = () => invokeMock.mock.calls.filter(([cmd]) => cmd === "git_log").length;

/** Each push is a fresh object, the way `worktree-status-changed` lands. */
const statusWith = (ahead: number): WorktreeStatus => ({ ...EMPTY_WORKTREE_STATUS, ahead });

function mount() {
  const [active, setActive] = createSignal(true);
  const [status, setStatus] = createSignal<WorktreeStatus>(statusWith(0));
  render(() => (
    <HistoryView worktree={WT} active={active()} status={status()} onOpenDiff={() => undefined} />
  ));
  return { setActive, setStatus };
}

describe("<HistoryView> live head-check", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    log = [C1];
    invokeMock.mockReset();
    invokeMock.mockImplementation(async (cmd: string) => (cmd === "git_log" ? log : []));
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("shows a commit made while the tab is open", async () => {
    const { setStatus } = mount();
    await vi.advanceTimersByTimeAsync(0);
    expect(screen.getByText("first")).toBeTruthy();
    expect(logCalls()).toBe(1);

    log = [C2, C1];
    setStatus(statusWith(1));
    await vi.advanceTimersByTimeAsync(250);
    expect(logCalls()).toBe(2);
    expect(screen.getByText("second")).toBeTruthy();
  });

  it("coalesces a burst of status pushes into one git log", async () => {
    const { setStatus } = mount();
    await vi.advanceTimersByTimeAsync(0);

    for (let i = 1; i <= 5; i += 1) setStatus(statusWith(i));
    await vi.advanceTimersByTimeAsync(1_000);
    expect(logCalls()).toBe(2);
  });

  it("does nothing while the tab is hidden", async () => {
    const { setActive, setStatus } = mount();
    await vi.advanceTimersByTimeAsync(0);

    setActive(false);
    setStatus(statusWith(1));
    await vi.advanceTimersByTimeAsync(1_000);
    expect(logCalls()).toBe(1);
  });
});
