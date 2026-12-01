import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn().mockResolvedValue([]),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

import { applySessionRelocation } from "./sessionRelocation";
import { setActiveProjectSlug } from "../stores/projectStore";
import {
  __resetRuntimeLayoutForTests,
  focusedPaneId,
  runtimeLayoutStore,
  setFocusedPaneId,
  setTabSessionId,
  splitPane,
  type PaneContent,
} from "../stores/runtimeLayoutStore";
import {
  __resetActiveWorktreeScopesForTests,
  getWorktreeScope,
  setActiveWorktree,
} from "../stores/worktreeStore";

const ROOT = "/repo";
const FEAT = "/repo-wt/feat";

function harnessPane(id: string, sessionId: string): PaneContent {
  const tabId = `tab-${id}`;
  return {
    id,
    kind: "claude-code",
    projectSlug: "p",
    worktreeId: ROOT,
    tabs: [{ id: tabId, sessionId }],
    activeTabId: tabId,
  };
}

function relocate(sessionId: string): void {
  applySessionRelocation({
    sessionId,
    projectSlug: "p",
    worktreeId: FEAT,
    previousWorktreeId: ROOT,
  });
}

describe("applySessionRelocation", () => {
  beforeEach(() => {
    __resetRuntimeLayoutForTests();
    __resetActiveWorktreeScopesForTests();
    setActiveProjectSlug("p");
    splitPane(harnessPane("a", "raum-a"), null, "right");
    splitPane(harnessPane("b", "raum-b"), "a", "right");
    setTabSessionId("a", "tab-a", "raum-a");
  });

  it("follows the focused pane out of a pinned worktree scope", () => {
    setActiveWorktree("p", ROOT);
    setFocusedPaneId("a");

    relocate("raum-a");

    expect(runtimeLayoutStore.panes.a.worktreeId).toBe(FEAT);
    expect(getWorktreeScope("p")).toEqual({ mode: "worktree", path: FEAT });
    expect(focusedPaneId()).toBe("a");
  });

  it("moves an unfocused pane without touching the user's scope", () => {
    setActiveWorktree("p", ROOT);
    setFocusedPaneId("b");

    relocate("raum-a");

    expect(runtimeLayoutStore.panes.a.worktreeId).toBe(FEAT);
    expect(getWorktreeScope("p")).toEqual({ mode: "worktree", path: ROOT });
    expect(focusedPaneId()).toBe("b");
  });

  it("keeps the all-worktrees scope when the focused pane moves", () => {
    setFocusedPaneId("a");

    relocate("raum-a");

    expect(runtimeLayoutStore.panes.a.worktreeId).toBe(FEAT);
    expect(getWorktreeScope("p")).toEqual({ mode: "all" });
  });
});
