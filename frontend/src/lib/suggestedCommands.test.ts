import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { toast } from "solid-sonner";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));
vi.mock("solid-sonner", () => ({ toast: { error: vi.fn() } }));

import {
  type CommandMenuRequest,
  type SuggestedCommand,
  type Suggestion,
  __resetSuggestedCommandsForTests,
  agentRouteBlocker,
  closeCommandMenu,
  commandMenu,
  commandRouteFrom,
  consumeRunSpawn,
  consumeRunSpawnFailure,
  gridCommands,
  onAgentStateChanged,
  pressCommand,
  runSuggested,
  setSuggestion,
} from "./suggestedCommands";
import { __resetAgentStoreForTests, updateSessionState } from "../stores/agentStore";
import {
  __resetRuntimeLayoutForTests,
  commandRouteOf,
  commandRunnerTab,
  flushActiveLayoutNow,
  runtimeLayoutStore,
  setTabSessionId,
  splitPane,
} from "../stores/runtimeLayoutStore";
import { removeTerminal, upsertTerminal } from "../stores/terminalStore";

const invokeMock = vi.mocked(invoke);
const toastError = vi.mocked(toast.error);
/** How often `name` was invoked (the layout's saves are invokes too). */
const invoked = (name: string): number =>
  invokeMock.mock.calls.filter(([called]) => called === name).length;

function command(text: string, extra: Partial<SuggestedCommand> = {}): SuggestedCommand {
  return { text, origin: "block", needs_tty: false, multiline: false, ...extra };
}

function suggestion(commands: SuggestedCommand[], at_ms = 1, session_id = "agent-1"): Suggestion {
  return { session_id, harness: "claude-code", commands, at_ms };
}

/** An agent pane in the layout, as the grid holds it. */
function placeAgentPane(): void {
  splitPane(
    {
      id: "cell-agent",
      kind: "claude-code",
      tabs: [{ id: "tab-agent", sessionId: "agent-1" }],
      activeTabId: "tab-agent",
      projectSlug: "raum",
      worktreeId: "/repo/wt",
    },
    null,
    "right",
  );
}

function runnerPanes() {
  return Object.values(runtimeLayoutStore.panes).filter((p) => p.id !== "cell-agent");
}

/** The runner pane `runSuggested` opened, spawned as `shellId`: what
 *  `surfaces.tsx` does once its shell session is up. */
function spawnRunner(shellId: string): void {
  const runner = runnerPanes().find((p) => p.tabs[0].pendingCommand !== undefined)!;
  upsertTerminal({
    session_id: shellId,
    project_slug: "raum",
    worktree_id: "/repo/wt",
    kind: "shell",
    created_unix: 1,
  });
  setTabSessionId(runner.id, runner.tabs[0].id, shellId);
  consumeRunSpawn(runner.id, runner.tabs[0].id, shellId);
}

const target = {
  sessionId: "agent-1",
  cellId: "cell-agent",
  projectSlug: "raum",
  worktreeId: "/repo/wt",
};

const at = (index: number): CommandMenuRequest => ({
  target,
  kind: "claude-code",
  index,
  x: 10,
  y: 20,
});

describe("suggestedCommands", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue(undefined);
    toastError.mockReset();
    __resetSuggestedCommandsForTests();
    __resetAgentStoreForTests();
    __resetRuntimeLayoutForTests();
  });

  afterEach(() => {
    removeTerminal("shell-1");
    removeTerminal("shell-2");
    vi.useRealTimers();
  });

  it("hands the grid each command's first line, and drops them for a reply without any", () => {
    setSuggestion(
      suggestion([
        command("make"),
        command("\n  cat <<'EOF' > notes\nhi\nEOF", { multiline: true }),
      ]),
    );
    expect(gridCommands("agent-1", "claude-code")).toEqual([
      { index: 0, text: "make" },
      { index: 1, text: "cat <<'EOF' > notes" },
    ]);
    expect(gridCommands("agent-2", "claude-code")).toBeUndefined();

    setSuggestion(suggestion([], 2));
    expect(gridCommands("agent-1", "claude-code")).toBeUndefined();
  });

  it("goes away when the agent works again", () => {
    setSuggestion(suggestion([command("make")]));
    onAgentStateChanged("agent-1", "working", true);
    expect(gridCommands("agent-1", "claude-code")).toBeDefined();
    onAgentStateChanged("agent-1", "completed");
    expect(gridCommands("agent-1", "claude-code")).toBeDefined();
    onAgentStateChanged("agent-1", "working");
    expect(gridCommands("agent-1", "claude-code")).toBeUndefined();
  });

  it("opens the menu at the first press, one at a time, and runs nothing", () => {
    placeAgentPane();
    setSuggestion(suggestion([command("make"), command("make test")]));
    pressCommand(at(1), false);
    expect(commandMenu()?.index).toBe(1);
    expect(gridCommands("agent-1", "claude-code")).toEqual([
      { index: 0, text: "make" },
      { index: 1, text: "make test", open: true },
    ]);
    expect(invokeMock).not.toHaveBeenCalled();
    expect(runnerPanes()).toHaveLength(0);

    pressCommand(at(0), false);
    expect(gridCommands("agent-1", "claude-code")?.map((c) => c.open)).toEqual([true, undefined]);
    // No such command: nothing opens.
    closeCommandMenu();
    pressCommand(at(5), false);
    expect(commandMenu()).toBeNull();

    // A new reply, or the agent working again, closes it.
    pressCommand(at(0), false);
    setSuggestion(suggestion([command("ls")], 2));
    expect(commandMenu()).toBeNull();
    pressCommand(at(0), false);
    onAgentStateChanged("agent-1", "working");
    expect(commandMenu()).toBeNull();
  });

  it("says why the agent's ! cannot run a command", () => {
    expect(agentRouteBlocker(command("make"), "completed")).toBeNull();
    expect(agentRouteBlocker(command("make"), "idle")).toBeNull();
    expect(agentRouteBlocker(command("make"), undefined)).toBeNull();
    expect(agentRouteBlocker(command("sudo make install", { needs_tty: true }), "idle")).toMatch(
      /terminal/,
    );
    expect(agentRouteBlocker(command("make"), "working")).toMatch(/working/);
    expect(agentRouteBlocker(command("make"), "waiting")).toMatch(/waiting/);
  });

  it("keeps the agent's ! once chosen: a press runs there, a right-click asks again", async () => {
    placeAgentPane();
    setSuggestion(
      suggestion([
        command("make"),
        command("ls -la", { shell: "bash" }),
        command("sudo make install", { needs_tty: true }),
      ]),
    );
    runSuggested(target, 1, "agent");
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("agent_run_suggested", {
        sessionId: "agent-1",
        command: { text: "ls -la", shell: "bash" },
      }),
    );
    expect(commandRouteOf("agent-1")).toBe("agent");
    expect(gridCommands("agent-1", "claude-code")?.map((c) => c.run)).toEqual([
      "Run in Claude",
      "Run in Claude",
      // `!` cannot run it: a press opens the menu, which says why.
      undefined,
    ]);

    invokeMock.mockClear();
    pressCommand(at(0), false);
    expect(commandMenu()).toBeNull();
    expect(invokeMock).toHaveBeenCalledWith("agent_run_suggested", {
      sessionId: "agent-1",
      command: { text: "make" },
    });

    invokeMock.mockClear();
    pressCommand(at(0), true);
    expect(commandMenu()?.index).toBe(0);
    closeCommandMenu();
    pressCommand(at(2), false);
    expect(commandMenu()?.index).toBe(2);
    closeCommandMenu();
    // Waiting for an answer, the agent takes no `!`: the press asks.
    updateSessionState("agent-1", "claude-code", "waiting", null);
    pressCommand(at(1), false);
    expect(commandMenu()?.index).toBe(1);
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("runs a double-click once", () => {
    vi.useFakeTimers();
    placeAgentPane();
    setSuggestion(suggestion([command("make")]));
    runSuggested(target, 0, "agent");
    invokeMock.mockClear();
    pressCommand(at(0), false);
    pressCommand(at(0), false);
    expect(invoked("agent_run_suggested")).toBe(1);
    vi.advanceTimersByTime(700);
    pressCommand(at(0), false);
    expect(invoked("agent_run_suggested")).toBe(2);
  });

  it("says why the agent refused the command", async () => {
    placeAgentPane();
    setSuggestion(suggestion([command("make")]));
    invokeMock.mockRejectedValueOnce("the agent's prompt box holds a draft");
    runSuggested(target, 0, "agent");
    await vi.waitFor(() =>
      expect(toastError).toHaveBeenCalledWith("Could not run the command", {
        description: "the agent's prompt box holds a draft",
      }),
    );
  });

  it("opens a terminal below the agent and types the command once its shell is up", () => {
    placeAgentPane();
    const focus = vi.fn();
    window.addEventListener("terminal-focus-requested", focus);
    setSuggestion(suggestion([command("make"), command("git status", { shell: "zsh" })]));

    runSuggested(target, 1, "terminal");
    const [runner] = runnerPanes();
    expect(runner?.kind).toBe("shell");
    expect(runner?.worktreeId).toBe("/repo/wt");
    expect(runner?.projectSlug).toBe("raum");
    expect(runner!.tabs[0]).toMatchObject({ runsFor: "tab-agent", pendingCommand: "git status" });
    expect(invokeMock).not.toHaveBeenCalled();

    spawnRunner("shell-1");
    expect(runtimeLayoutStore.panes[runner!.id]?.tabs[0].pendingCommand).toBeUndefined();
    expect(invokeMock).toHaveBeenCalledWith("terminal_run_command", {
      sessionId: "shell-1",
      text: "git status",
      newShell: true,
    });
    expect(focus).toHaveBeenCalledTimes(1);
    expect(commandRouteOf("agent-1")).toBe("terminal");
    expect(commandRunnerTab("agent-1")?.sessionId).toBe("shell-1");
    // The buttons stay, and now say where a click runs them.
    expect(gridCommands("agent-1", "claude-code")?.map((c) => c.run)).toEqual([
      "Run in a terminal",
      "Run in a terminal",
    ]);
    window.removeEventListener("terminal-focus-requested", focus);
  });

  it("types the next command into the same terminal, and opens another when it is busy or gone", async () => {
    placeAgentPane();
    setSuggestion(suggestion([command("make"), command("make test"), command("ls")]));
    runSuggested(target, 0, "terminal");
    spawnRunner("shell-1");
    invokeMock.mockClear();

    pressCommand(at(1), false);
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("terminal_run_command", {
        sessionId: "shell-1",
        text: "make test",
        newShell: false,
      }),
    );
    expect(runnerPanes()).toHaveLength(1);

    // Busy with something else: the command gets a terminal of its own,
    // which runs the agent's commands from then on.
    vi.useFakeTimers();
    invokeMock.mockRejectedValueOnce("the terminal is busy (npm)");
    pressCommand(at(2), false);
    await vi.waitFor(() => expect(runnerPanes()).toHaveLength(2));
    expect(toastError).not.toHaveBeenCalled();
    const fresh = runnerPanes().find((p) => p.tabs[0].pendingCommand === "ls")!;
    expect(commandRunnerTab("agent-1")?.id).toBe(fresh.tabs[0].id);
    expect(runnerPanes().filter((p) => p.tabs[0].runsFor)).toHaveLength(1);

    // Still starting, it takes no second command.
    vi.advanceTimersByTime(700);
    pressCommand(at(2), false);
    await vi.waitFor(() => expect(toastError).toHaveBeenCalledTimes(1));
    expect(runnerPanes()).toHaveLength(2);

    // Its shell gone, the next press opens another again.
    spawnRunner("shell-2");
    vi.advanceTimersByTime(700);
    invokeMock.mockRejectedValueOnce("the terminal is gone");
    pressCommand(at(0), false);
    await vi.waitFor(() => expect(runnerPanes()).toHaveLength(3));
  });

  it("says why a terminal run failed", async () => {
    placeAgentPane();
    setSuggestion(suggestion([command("make")]));
    runSuggested(target, 0, "terminal");
    spawnRunner("shell-1");
    invokeMock.mockRejectedValueOnce("tmux is gone");
    runSuggested(target, 0, "terminal");
    await vi.waitFor(() => expect(toastError).toHaveBeenCalledTimes(1));
    expect(toastError.mock.calls[0][1]).toEqual({ description: "tmux is gone" });

    // A pane that is not in the grid has nowhere to open a terminal.
    runSuggested({ sessionId: "agent-1" }, 0, "terminal");
    removeTerminal("shell-1");
    runSuggested({ sessionId: "agent-1" }, 0, "terminal");
    await vi.waitFor(() => expect(toastError).toHaveBeenCalledTimes(2));
  });

  it("reports a runner terminal that failed to spawn", () => {
    placeAgentPane();
    setSuggestion(suggestion([command("make")]));
    runSuggested(target, 0, "terminal");
    const [runner] = runnerPanes();
    consumeRunSpawnFailure(runner!.id, runner!.tabs[0].id, "tmux is gone");
    expect(toastError).toHaveBeenCalledWith("Could not run the command", {
      description: "tmux is gone",
    });
  });

  it("saves the choice and the runner's link with the layout, but not a pending command", async () => {
    placeAgentPane();
    setSuggestion(suggestion([command("make")]));
    runSuggested(target, 0, "terminal");
    invokeMock.mockClear();
    await flushActiveLayoutNow();
    const saved = invokeMock.mock.calls.find(([name]) => name === "active_layout_save")?.[1] as {
      layout: { cells: { tabs: Record<string, unknown>[] }[] };
    };
    const tabs = saved.layout.cells.flatMap((c) => c.tabs);
    expect(tabs.find((t) => t.id === "tab-agent")).toMatchObject({ command_route: "terminal" });
    const runner = tabs.find((t) => t.id !== "tab-agent")!;
    expect(runner.runs_for).toBe("tab-agent");
    expect(Object.keys(runner)).not.toContain("pendingCommand");

    expect(commandRouteFrom("agent")).toBe("agent");
    expect(commandRouteFrom("terminal")).toBe("terminal");
    expect(commandRouteFrom("elsewhere")).toBeUndefined();
    expect(commandRouteFrom(undefined)).toBeUndefined();
  });
});
