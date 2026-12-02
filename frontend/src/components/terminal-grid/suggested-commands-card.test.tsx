import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));

import { SuggestedCommandsCard } from "./suggested-commands-card";
import {
  type SuggestedCommand,
  __resetSuggestedCommandsForTests,
  __setRunnerShellForTests,
  runInShell,
  setSuggestion,
} from "../../lib/suggestedCommands";
import { __resetAgentStoreForTests, updateSessionState } from "../../stores/agentStore";
import { removeTerminal, upsertTerminal } from "../../stores/terminalStore";

const invokeMock = vi.mocked(invoke);

function command(text: string, extra: Partial<SuggestedCommand> = {}): SuggestedCommand {
  return { text, origin: "block", needs_tty: false, multiline: false, risky: false, ...extra };
}

function show(commands: SuggestedCommand[]): void {
  setSuggestion({ session_id: "agent-1", harness: "claude-code", commands, at_ms: Date.now() });
}

function mount(onKeyboardBack = vi.fn()) {
  const view = render(() => (
    <SuggestedCommandsCard
      sessionId="agent-1"
      kind="claude-code"
      cellId="cell-agent"
      onKeyboardBack={onKeyboardBack}
    />
  ));
  return { ...view, onKeyboardBack };
}

describe("SuggestedCommandsCard", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    invokeMock.mockResolvedValue(undefined);
    __resetSuggestedCommandsForTests();
    __resetAgentStoreForTests();
    updateSessionState("agent-1", "claude-code", "completed", null);
  });

  afterEach(() => {
    cleanup();
    removeTerminal("shell-1");
    vi.useRealTimers();
  });

  it("shows nothing without a suggestion", () => {
    const { queryByTestId } = mount();
    expect(queryByTestId("suggested-commands-card")).toBeNull();
  });

  it("lists the commands, with a checkbox each only when there are several", () => {
    show([command("make"), command("rm -rf build", { risky: true })]);
    const { getByText, getAllByRole } = mount();
    expect(getByText("make")).toBeTruthy();
    expect(getByText("rm -rf build")).toBeTruthy();
    expect(getByText("risky")).toBeTruthy();
    expect(getAllByRole("checkbox")).toHaveLength(2);
  });

  it("runs in the agent by default and hands the keyboard back", async () => {
    show([command("make")]);
    const { getByRole, queryAllByRole, onKeyboardBack } = mount();
    expect(queryAllByRole("checkbox")).toHaveLength(0);
    const agent = getByRole("button", { name: /Run in Claude/ });
    expect(agent.className).toContain("bg-foreground");
    fireEvent.click(agent);
    expect(onKeyboardBack).toHaveBeenCalled();
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("agent_run_suggested", {
        sessionId: "agent-1",
        commands: [{ text: "make" }],
      }),
    );
  });

  it("passes multiline shell source and its dialect unchanged to the agent route", async () => {
    const text = "cat <<'EOF'\nhello\nEOF";
    show([command(text, { multiline: true, shell: "bash" })]);
    const { getByRole } = mount();
    const button = getByRole("button", { name: /Run in Claude/ }) as HTMLButtonElement;
    expect(button.disabled).toBe(false);
    fireEvent.click(button);
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("agent_run_suggested", {
        sessionId: "agent-1",
        commands: [{ text, shell: "bash" }],
      }),
    );
  });

  it("says why a command that wants a terminal does not run in the agent", () => {
    show([command("sudo make install", { needs_tty: true })]);
    const { getByRole } = mount();
    const agent = getByRole("button", { name: /Run in Claude/ }) as HTMLButtonElement;
    expect(agent.disabled).toBe(true);
    expect(agent.title).toMatch(/terminal/);
    const shell = getByRole("button", { name: /Run in shell/ });
    expect(shell.className).toContain("bg-foreground");
  });

  it("offers the shell's output once its commands are done", async () => {
    vi.useFakeTimers();
    upsertTerminal({
      session_id: "shell-1",
      project_slug: null,
      worktree_id: null,
      kind: "shell",
      created_unix: 1,
    });
    __setRunnerShellForTests("agent-1", "shell-1");
    show([command("make")]);
    await runInShell({ sessionId: "agent-1", cellId: "cell-agent" });

    const { getByRole } = mount();
    const waiting = getByRole("button", { name: /Running in shell/ }) as HTMLButtonElement;
    expect(waiting.disabled).toBe(true);

    invokeMock.mockImplementation(async (cmd) => cmd === "terminal_commands_finished");
    await vi.advanceTimersByTimeAsync(1000);
    const send = getByRole("button", { name: /Send output to Claude/ }) as HTMLButtonElement;
    expect(send.disabled).toBe(false);

    invokeMock.mockResolvedValue(undefined);
    fireEvent.click(send);
    await vi.advanceTimersByTimeAsync(0);
    expect(invokeMock).toHaveBeenCalledWith("agent_send_shell_output", {
      agentSessionId: "agent-1",
      shellSessionId: "shell-1",
      runId: expect.any(String),
    });
  });
});
