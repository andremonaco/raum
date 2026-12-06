import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));
vi.mock("solid-sonner", () => ({ toast: { error: vi.fn() } }));

import { invoke } from "@tauri-apps/api/core";
import {
  type CommandMenuRequest,
  type SuggestedCommand,
  __resetSuggestedCommandsForTests,
  commandMenu,
  openCommandMenu,
  setSuggestion,
} from "../../lib/suggestedCommands";
import { __resetAgentStoreForTests, updateSessionState } from "../../stores/agentStore";
import {
  __resetRuntimeLayoutForTests,
  commandRouteOf,
  runtimeLayoutStore,
  splitPane,
} from "../../stores/runtimeLayoutStore";
import { CommandMenuHost, commandPreview } from "./command-menu";

/**
 * The menu of where to run a suggested command (`command-menu.tsx`): it
 * opens from a run button's `command-press` event, and only an item runs,
 * and is kept as where the agent's commands run.
 */

function command(text: string, extra: Partial<SuggestedCommand> = {}): SuggestedCommand {
  return { text, origin: "block", needs_tty: false, multiline: false, ...extra };
}

const request = (index = 0): CommandMenuRequest => ({
  target: { sessionId: "agent-1", cellId: "cell-agent", projectSlug: "raum", worktreeId: "/wt" },
  kind: "claude-code",
  index,
  x: 120,
  y: 60,
});

const menu = (): HTMLElement | null => document.querySelector('[role="menu"]');
/** An item by what assistive tech reads for it. */
const item = (label: RegExp): HTMLButtonElement =>
  Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find((el) =>
    label.test(el.getAttribute("aria-label") ?? el.textContent ?? ""),
  )!;
const shownCommand = (): HTMLElement | null =>
  document.querySelector('[data-testid="command-menu-command"]');

describe("commandPreview", () => {
  it("is the first line, cut short with an ellipsis", () => {
    expect(commandPreview("git status --short")).toBe("git status --short");
    expect(commandPreview("echo 0123456789", 10)).toBe("echo 0123…");
    // Not mid-blank, and not inside a character.
    expect(commandPreview("echo  abcdef", 7)).toBe("echo…");
    expect(commandPreview("echo 🎉🎉🎉", 7)).toBe("echo 🎉…");
  });

  it("marks a command that goes on over more lines", () => {
    expect(commandPreview("\ncat <<'EOF' > notes\nhi\nEOF")).toBe("cat <<'EOF' > notes …");
    expect(commandPreview("  make  \n\n")).toBe("make");
  });
});

describe("command menu", () => {
  let setPlacement: (value: string) => void = () => {};

  beforeEach(() => {
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockResolvedValue(undefined);
    __resetSuggestedCommandsForTests();
    __resetAgentStoreForTests();
    __resetRuntimeLayoutForTests();
    splitPane(
      {
        id: "cell-agent",
        kind: "claude-code",
        tabs: [{ id: "tab-agent", sessionId: "agent-1" }],
        activeTabId: "tab-agent",
        projectSlug: "raum",
        worktreeId: "/wt",
      },
      null,
      "right",
    );
    setSuggestion({
      session_id: "agent-1",
      harness: "claude-code",
      at_ms: 1,
      commands: [
        command("git status --short"),
        command("sudo make install", { needs_tty: true }),
        command("\ncat <<'EOF' > notes\nhi\nEOF", { multiline: true }),
      ],
    });
    const [placement, set] = createSignal("view|layout");
    setPlacement = set;
    render(() => <CommandMenuHost placement={placement} />);
  });

  afterEach(() => {
    cleanup();
    __resetSuggestedCommandsForTests();
    vi.clearAllMocks();
  });

  it("offers the agent's ! and a terminal under the button, headed by the command", () => {
    openCommandMenu(request(2));
    expect(menu()?.style.left).toBe("120px");
    expect(menu()?.style.top).toBe("60px");
    // The command as a shell line, its full text the tip.
    expect(shownCommand()?.textContent).toBe("$cat <<'EOF' > notes …");
    expect(shownCommand()?.title).toBe("cat <<'EOF' > notes\nhi\nEOF");
    expect(menu()?.textContent).toContain("Run in");
    // Icons only; the tips say what they do, and that the choice is kept.
    expect(item(/Run in Claude/).textContent).toBe("");
    expect(item(/Run in Claude/).querySelector("svg")).not.toBeNull();
    expect(item(/Run in Claude/).title).toMatch(/with ! .*Kept for its next commands/);
    expect(item(/Run in Claude/).disabled).toBe(false);
    expect(item(/Run in a terminal/).textContent).toBe("");
    expect(item(/Run in a terminal/).title).toMatch(/Kept for Claude's next commands/);
    expect(item(/Run in a terminal/).disabled).toBe(false);
    // No footnote while nothing is greyed out.
    expect(menu()?.textContent).toBe("$cat <<'EOF' > notes …Run in");
    // Opening it ran nothing, and chose nothing.
    expect(invoke).not.toHaveBeenCalled();
    expect(commandRouteOf("agent-1")).toBeUndefined();
  });

  it("runs the command with ! in the agent, and keeps that", async () => {
    openCommandMenu(request(0));
    fireEvent.click(item(/Run in Claude/));
    expect(menu()).toBeNull();
    await vi.waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("agent_run_suggested", {
        sessionId: "agent-1",
        command: { text: "git status --short" },
      }),
    );
    expect(commandRouteOf("agent-1")).toBe("agent");
  });

  it("runs the command in a terminal below the agent, and keeps that", () => {
    openCommandMenu(request(0));
    fireEvent.click(item(/Run in a terminal/));
    expect(menu()).toBeNull();
    const runner = Object.values(runtimeLayoutStore.panes).find((p) => p.id !== "cell-agent");
    expect(runner?.kind).toBe("shell");
    expect(runner?.tabs[0]).toMatchObject({
      runsFor: "tab-agent",
      pendingCommand: "git status --short",
    });
    expect(commandRouteOf("agent-1")).toBe("terminal");
  });

  it("greys the agent's ! out, with the reason, when it cannot run the command", () => {
    openCommandMenu(request(1));
    const agent = item(/Run in Claude/);
    expect(agent.disabled).toBe(true);
    expect(agent.title).toMatch(/input on a terminal/);
    expect(menu()?.textContent).toContain("It asks for input on a terminal");
    fireEvent.click(agent);
    expect(menu()).not.toBeNull();

    // While the agent is busy, for any command.
    openCommandMenu(request(0));
    expect(item(/Run in Claude/).disabled).toBe(false);
    updateSessionState("agent-1", "claude-code", "waiting", null);
    expect(item(/Run in Claude/).disabled).toBe(true);
    expect(item(/Run in Claude/).title).toMatch(/waiting/);
    expect(item(/Run in a terminal/).disabled).toBe(false);
  });

  it("closes without running on a click beside it, Escape, or the layout moving", () => {
    openCommandMenu(request(0));
    fireEvent.pointerDown(document.querySelector('[data-testid="command-menu-backdrop"]')!);
    expect(commandMenu()).toBeNull();

    openCommandMenu(request(0));
    fireEvent.keyDown(menu()!, { key: "Escape" });
    expect(commandMenu()).toBeNull();

    openCommandMenu(request(0));
    setPlacement("view|moved");
    expect(commandMenu()).toBeNull();
    expect(invoke).not.toHaveBeenCalled();
  });

  it("moves between the two buttons with the arrow keys, either way", () => {
    openCommandMenu(request(0));
    fireEvent.keyDown(menu()!, { key: "ArrowRight" });
    expect(document.activeElement).toBe(item(/Run in Claude/));
    fireEvent.keyDown(menu()!, { key: "ArrowRight" });
    expect(document.activeElement).toBe(item(/Run in a terminal/));
    fireEvent.keyDown(menu()!, { key: "ArrowDown" });
    expect(document.activeElement).toBe(item(/Run in Claude/));
    fireEvent.keyDown(menu()!, { key: "ArrowLeft" });
    expect(document.activeElement).toBe(item(/Run in a terminal/));
    expect(menu()?.getAttribute("aria-orientation")).toBe("horizontal");
  });

  it("closes when its command goes away", () => {
    openCommandMenu(request(0));
    setSuggestion({ session_id: "agent-1", harness: "claude-code", at_ms: 2, commands: [] });
    expect(menu()).toBeNull();
  });
});
