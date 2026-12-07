/**
 * The cross-component deep link: Spotlight and the attention rail select a
 * worktree and then dispatch `raum:worktree-tab-requested`. Only the tab whose
 * path matches may react, and a collapsed tab has to open itself first.
 */
import { cleanup, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => null),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: vi.fn(),
  openPath: vi.fn(),
  revealItemInDir: vi.fn(),
}));

import { WorktreeTab, worktreeNameIsBranch } from "./worktree-tab";
import { WorktreeAccordion } from "./worktree-accordion";
import { __resetGithubStoreForTests, applyPrChanged } from "../../stores/githubStore";
import {
  __resetTerminalStoreForTests,
  applyAgentStateToTerminal,
  setTerminals,
} from "../../stores/terminalStore";
import {
  __resetActiveWorktreeScopesForTests,
  activeWorktreeStore,
  cacheWorktreeList,
  clearWorktreeListCache,
  setActiveWorktree,
  type Worktree,
} from "../../stores/worktreeStore";

const WT: Worktree = {
  branch: "feat/x",
  path: "/wt/a",
  head: "abc123",
  locked: false,
  detached: false,
  upstream: "origin/main",
  baseBranch: "main",
};

const requestTab = (path: string) => {
  window.dispatchEvent(
    new CustomEvent("raum:worktree-tab-requested", { detail: { path, tab: "github" } }),
  );
};

afterEach(() => {
  cleanup();
  __resetTerminalStoreForTests();
  __resetGithubStoreForTests();
  __resetActiveWorktreeScopesForTests();
  clearWorktreeListCache("demo");
});

it("selects the root grid before opening the branch picker", () => {
  const root = { ...WT, path: "/repo", branch: "dev" };
  cacheWorktreeList("demo", [root, WT]);
  render(() => (
    <WorktreeAccordion
      project={{
        slug: "demo",
        name: "Demo",
        color: "",
        sigil: "",
        rootPath: root.path,
        inRepoSettings: false,
        hasRaumToml: false,
        hidden: false,
      }}
      createOpen={false}
      onRequestCreate={() => undefined}
      onCreateClose={() => undefined}
    />
  ));

  // The accordion opens the root detail on mount, independently of grid selection.
  const rootRow = screen.getByRole("button", { name: "dev" });
  rootRow.click();
  expect(activeWorktreeStore.byProject.demo).toEqual({ mode: "worktree", path: root.path });
  expect(screen.queryByRole("menu", { name: "Switch branch" })).toBeNull();

  rootRow.click();
  expect(screen.getByRole("menu", { name: "Switch branch" })).toBeTruthy();

  setActiveWorktree("demo", WT.path);
  expect(screen.queryByRole("menu", { name: "Switch branch" })).toBeNull();
  rootRow.click();
  expect(activeWorktreeStore.byProject.demo).toEqual({ mode: "worktree", path: root.path });
  expect(screen.queryByRole("menu", { name: "Switch branch" })).toBeNull();
});

describe("worktreeNameIsBranch", () => {
  it("treats raum's own folder spellings of the branch as no name of its own", () => {
    expect(worktreeNameIsBranch("fix-tmux-38-pause-fence", "fix/tmux-38-pause-fence")).toBe(true);
    expect(worktreeNameIsBranch("tmux-38-pause-fence", "fix/tmux-38-pause-fence")).toBe(true);
    expect(worktreeNameIsBranch("Feat_Dark.Mode", "feat/dark-mode")).toBe(true);
    expect(worktreeNameIsBranch("doppel-lane2", "doppel/second-self-lane2")).toBe(false);
    expect(worktreeNameIsBranch("hotfix", "fix/login-timeout")).toBe(false);
  });
});

describe("<WorktreeTab> header", () => {
  it("heads a worktree with a name of its own by that name, the branch beneath", () => {
    render(() => (
      <WorktreeTab
        worktree={{
          ...WT,
          path: "/repo/.raum/doppel-lane2",
          branch: "doppel/second-self-lane2",
          baseBranch: "dev",
        }}
        projectSlug="demo"
        isActive={false}
        isOpen={false}
        isMain={false}
        mainBranchFallback="main"
        onToggle={() => undefined}
      />
    ));

    expect(screen.getByRole("button", { name: "doppel-lane2" })).toBeTruthy();
    expect(screen.getByText("doppel/second-self-lane2")).toBeTruthy();
    expect(screen.getByText("from dev")).toBeTruthy();
  });

  it("names the branch on its own line and the base beneath it, both selecting", () => {
    const onToggle = vi.fn();
    render(() => (
      <WorktreeTab
        worktree={{
          ...WT,
          path: "/repo/.raum/doppel-second-self-learning",
          branch: "doppel/second-self-learning",
        }}
        projectSlug="demo"
        isActive={false}
        isOpen={false}
        isMain={false}
        mainBranchFallback="main"
        onToggle={onToggle}
        onRequestDelete={() => undefined}
      />
    ));

    // The folder only spells the branch: the button's name is the branch
    // alone, and the base sits outside it.
    expect(screen.queryByText("doppel-second-self-learning")).toBeNull();
    screen.getByRole("button", { name: "doppel/second-self-learning" }).click();
    expect(onToggle).toHaveBeenCalledTimes(1);

    screen.getByText("from main").click();
    expect(onToggle).toHaveBeenCalledTimes(2);

    // The row's own actions do not select it.
    screen.getByRole("button", { name: "Delete worktree" }).click();
    expect(onToggle).toHaveBeenCalledTimes(2);
  });
});

describe("<WorktreeTab> waiting sessions", () => {
  const harness = (session_id: string, worktree_id: string) => ({
    session_id,
    project_slug: "demo",
    worktree_id,
    kind: "claude-code" as const,
    created_unix: 1,
  });

  it("counts the worktree's own sessions waiting for input, and clears when answered", () => {
    setTerminals([
      harness("a-1", "/wt/a"),
      harness("a-2", "/wt/a"),
      harness("a-3", "/wt/a"),
      harness("b-1", "/wt/b"),
    ]);
    applyAgentStateToTerminal("a-1", "waiting");
    applyAgentStateToTerminal("a-2", "waiting");
    applyAgentStateToTerminal("a-3", "working");
    applyAgentStateToTerminal("b-1", "waiting");
    render(() => (
      <WorktreeTab
        worktree={WT}
        projectSlug="demo"
        isActive={false}
        isOpen={false}
        isMain={false}
        mainBranchFallback="main"
        onToggle={() => undefined}
      />
    ));

    // Two of its own waiting; the working one and the other worktree's don't count.
    const badge = screen.getByText("2");
    expect(badge.className).toContain("text-warning");

    applyAgentStateToTerminal("a-1", "idle");
    expect(screen.getByText("1")).toBeTruthy();

    applyAgentStateToTerminal("a-2", "working");
    expect(screen.queryByText("1")).toBeNull();
  });
});

describe("<WorktreeTab> deep link", () => {
  it("opens a collapsed tab when its own path is requested", () => {
    const onToggle = vi.fn();
    render(() => (
      <WorktreeTab
        worktree={WT}
        projectSlug="demo"
        isActive={false}
        isOpen={false}
        isMain={false}
        mainBranchFallback="main"
        onToggle={onToggle}
        onRequestDelete={() => undefined}
      />
    ));

    requestTab("/wt/a");
    expect(onToggle).toHaveBeenCalledTimes(1);
  });

  it("routes the PR chip through the same event", async () => {
    applyPrChanged({
      path: "/wt/a",
      available: true,
      pr: {
        number: 412,
        title: "Add the thing",
        url: "https://github.com/o/r/pull/412",
        state: "OPEN",
        isDraft: false,
        author: "andre",
        baseRefName: "main",
        headRefName: "feat/x",
        headRefOid: "abc123",
        reviewDecision: "APPROVED",
        mergeable: "MERGEABLE",
        mergeStateStatus: "CLEAN",
        checks: [],
        checksSummary: { total: 0, pass: 0, fail: 0, pending: 0, skipped: 0 },
        rollup: "pass",
        commitCount: 3,
        updatedAt: "2026-09-16T12:00:00Z",
      },
    });
    const onToggle = vi.fn();
    render(() => (
      <WorktreeTab
        worktree={WT}
        projectSlug="demo"
        isActive={false}
        isOpen={false}
        isMain={false}
        mainBranchFallback="main"
        onToggle={onToggle}
        onRequestDelete={() => undefined}
      />
    ));

    // Assert on the dispatched event, not just the toggle: a chip whose
    // handler never fired would bubble to the header button and toggle anyway.
    const seen: Array<{ path?: string; tab?: string }> = [];
    const spy = (ev: Event) => seen.push((ev as CustomEvent).detail);
    window.addEventListener("raum:worktree-tab-requested", spy);
    screen.getByText("#412").click();
    window.removeEventListener("raum:worktree-tab-requested", spy);

    expect(seen).toEqual([{ path: "/wt/a", tab: "github" }]);
    expect(onToggle).toHaveBeenCalledTimes(1);
  });

  it("ignores a request aimed at another worktree", () => {
    const onToggle = vi.fn();
    render(() => (
      <WorktreeTab
        worktree={WT}
        projectSlug="demo"
        isActive={false}
        isOpen={false}
        isMain={false}
        mainBranchFallback="main"
        onToggle={onToggle}
        onRequestDelete={() => undefined}
      />
    ));

    requestTab("/wt/other");
    expect(onToggle).not.toHaveBeenCalled();
  });
});
