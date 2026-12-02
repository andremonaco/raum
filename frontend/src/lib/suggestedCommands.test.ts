import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));

import {
  type SuggestedCommand,
  type Suggestion,
  __resetSuggestedCommandsForTests,
  __setRunnerShellForTests,
  agentRouteBlocker,
  consumeRunSpawn,
  clearSuggestion,
  defaultRoute,
  onAgentStateChanged,
  onSessionRemoved,
  runDefault,
  runInAgent,
  runInShell,
  sendShellOutput,
  setShellDone,
  setSuggestion,
  suggestionCard,
  toggleSelected,
} from "./suggestedCommands";
import { __resetAgentStoreForTests, updateSessionState } from "../stores/agentStore";
import {
  __resetRuntimeLayoutForTests,
  runtimeLayoutStore,
  splitPane,
} from "../stores/runtimeLayoutStore";
import { removeTerminal, upsertTerminal } from "../stores/terminalStore";

const invokeMock = vi.mocked(invoke);

function command(text: string, extra: Partial<SuggestedCommand> = {}): SuggestedCommand {
  return { text, origin: "block", needs_tty: false, multiline: false, risky: false, ...extra };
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

const target = {
  sessionId: "agent-1",
  cellId: "cell-agent",
  projectSlug: "raum",
  worktreeId: "/repo/wt",
};

describe("suggestedCommands", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue(undefined);
    __resetSuggestedCommandsForTests();
    __resetAgentStoreForTests();
    __resetRuntimeLayoutForTests();
  });

  afterEach(() => {
    removeTerminal("shell-1");
  });

  it("shows a card with every command selected, and drops it for a reply without any", () => {
    setSuggestion(suggestion([command("make"), command("make test")]));
    expect(suggestionCard("agent-1")?.selected).toEqual([true, true]);
    expect(suggestionCard("agent-1")?.phase).toBe("ready");

    toggleSelected("agent-1", 0);
    // The same suggestion again (a reload's seed) keeps the selection.
    setSuggestion(suggestion([command("make"), command("make test")]));
    expect(suggestionCard("agent-1")?.selected).toEqual([false, true]);

    setSuggestion(suggestion([], 2));
    expect(suggestionCard("agent-1")).toBeUndefined();
  });

  it("says why the agent's shell escape cannot take a selection", () => {
    expect(agentRouteBlocker([command("make")], "completed")).toBeNull();
    expect(agentRouteBlocker([command("make")], "idle")).toBeNull();
    expect(agentRouteBlocker([], "completed")).toMatch(/select/i);
    expect(agentRouteBlocker([command("sudo make install", { needs_tty: true })], "idle")).toMatch(
      /terminal/,
    );
    expect(
      agentRouteBlocker([command("cat <<EOF\nhi\nEOF", { multiline: true })], "idle"),
    ).toBeNull();
    expect(agentRouteBlocker([command("make")], "working")).toMatch(/working/);
    expect(agentRouteBlocker([command("make")], "waiting")).toMatch(/waiting/);
  });

  it("defaults to the agent when it can run them, else to a shell", () => {
    setSuggestion(suggestion([command("make")]));
    expect(defaultRoute(suggestionCard("agent-1")!, "completed")).toBe("agent");
    setSuggestion(suggestion([command("sudo make install", { needs_tty: true })], 2));
    expect(defaultRoute(suggestionCard("agent-1")!, "completed")).toBe("shell");
  });

  it("goes away when the agent works again, unless its commands still run in a shell", () => {
    setSuggestion(suggestion([command("make")]));
    onAgentStateChanged("agent-1", "working", true);
    expect(suggestionCard("agent-1")).toBeDefined();
    onAgentStateChanged("agent-1", "completed");
    expect(suggestionCard("agent-1")).toBeDefined();
    onAgentStateChanged("agent-1", "working");
    expect(suggestionCard("agent-1")).toBeUndefined();
  });

  it("runs the selected commands in the agent and clears the card", async () => {
    setSuggestion(suggestion([command("make"), command("make test")]));
    toggleSelected("agent-1", 1);
    await runInAgent("agent-1");
    expect(invokeMock).toHaveBeenCalledWith("agent_run_suggested", {
      sessionId: "agent-1",
      commands: [{ text: "make" }],
    });
    expect(suggestionCard("agent-1")).toBeUndefined();
  });

  it("keeps the card with the reason when the agent refuses", async () => {
    invokeMock.mockRejectedValueOnce("the agent's prompt box holds a draft");
    setSuggestion(suggestion([command("make")]));
    await runInAgent("agent-1");
    expect(suggestionCard("agent-1")?.phase).toBe("ready");
    expect(suggestionCard("agent-1")?.error).toMatch(/draft/);
  });

  it("opens a runner shell below the agent and adopts it once it spawned", async () => {
    placeAgentPane();
    const focus = vi.fn();
    window.addEventListener("terminal-focus-requested", focus);
    setSuggestion(suggestion([command("sudo make install", { needs_tty: true })]));

    await runInShell(target);

    const runnerPane = Object.values(runtimeLayoutStore.panes).find((p) => p.id !== "cell-agent");
    expect(runnerPane?.kind).toBe("shell");
    expect(runnerPane?.worktreeId).toBe("/repo/wt");
    const tab = runnerPane!.tabs[0];
    expect(tab.pendingRun).toEqual({
      agentSessionId: "agent-1",
      runId: expect.any(String),
      commands: [{ text: "sudo make install" }],
    });
    expect(suggestionCard("agent-1")?.phase).toBe("starting-shell");
    expect(suggestionCard("agent-1")?.shellSessionId).toBeUndefined();

    consumeRunSpawn(runnerPane!.id, tab.id, "shell-1");
    expect(runtimeLayoutStore.panes[runnerPane!.id]?.tabs[0].pendingRun).toBeUndefined();
    expect(suggestionCard("agent-1")?.shellSessionId).toBe("shell-1");
    expect(focus).toHaveBeenCalledTimes(1);
    window.removeEventListener("terminal-focus-requested", focus);
  });

  it("reuses a live runner shell, and opens another when it is busy", async () => {
    placeAgentPane();
    upsertTerminal({
      session_id: "shell-1",
      project_slug: "raum",
      worktree_id: "/repo/wt",
      kind: "shell",
      created_unix: 1,
    });
    __setRunnerShellForTests("agent-1", "shell-1");
    setSuggestion(suggestion([command("make")]));

    await runInShell(target);
    expect(invokeMock).toHaveBeenCalledWith("terminal_run_in_shell", {
      sessionId: "shell-1",
      run: { runId: expect.any(String), agentSessionId: "agent-1", commands: [{ text: "make" }] },
    });
    expect(suggestionCard("agent-1")?.shellSessionId).toBe("shell-1");
    expect(Object.keys(runtimeLayoutStore.panes)).toHaveLength(1);

    // The user dismissed the earlier run. A busy runner cannot take the next one.
    clearSuggestion("agent-1");
    setSuggestion(suggestion([command("make test")], 2));
    invokeMock.mockRejectedValueOnce("the shell pane is busy with another run");
    await runInShell(target);
    expect(Object.keys(runtimeLayoutStore.panes)).toHaveLength(2);
  });

  it("sends the runner's output to the agent once it is done", async () => {
    setSuggestion(suggestion([command("make")]));
    __setRunnerShellForTests("agent-1", "shell-1");
    upsertTerminal({
      session_id: "shell-1",
      project_slug: null,
      worktree_id: null,
      kind: "shell",
      created_unix: 1,
    });
    await runInShell(target);
    const runId = suggestionCard("agent-1")!.shellRunId!;
    await sendShellOutput("agent-1");
    expect(invokeMock).not.toHaveBeenCalledWith("agent_send_shell_output", expect.anything());
    setShellDone("agent-1", runId);
    await sendShellOutput("agent-1");
    expect(invokeMock).toHaveBeenCalledWith("agent_send_shell_output", {
      agentSessionId: "agent-1",
      shellSessionId: "shell-1",
      runId,
    });
    expect(suggestionCard("agent-1")).toBeUndefined();
  });

  it("forgets a runner that was closed", async () => {
    placeAgentPane();
    setSuggestion(suggestion([command("make")]));
    await runInShell(target);
    const runnerPane = Object.values(runtimeLayoutStore.panes).find((p) => p.id !== "cell-agent")!;
    consumeRunSpawn(runnerPane.id, runnerPane.tabs[0].id, "shell-1");

    onSessionRemoved("shell-1");
    expect(suggestionCard("agent-1")?.phase).toBe("ready");
    expect(suggestionCard("agent-1")?.shellSessionId).toBeUndefined();
  });

  it("runs the default action from the shortcut", async () => {
    updateSessionState("agent-1", "claude-code", "completed", null);
    setSuggestion(suggestion([command("make")]));
    runDefault(target);
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("agent_run_suggested", {
        sessionId: "agent-1",
        commands: [{ text: "make" }],
      }),
    );
  });
});
