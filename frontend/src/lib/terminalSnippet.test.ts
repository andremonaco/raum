import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

interface FakePane {
  id: string;
  tabs: { id: string; sessionId?: string }[];
  activeTabId: string;
  lastSnippet?: string;
  lastActivityMs?: number;
}

const h = vi.hoisted(() => ({
  panes: {} as Record<string, FakePane>,
  minimized: new Set<string>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("../stores/runtimeLayoutStore", () => ({
  runtimeLayoutStore: {
    get panes() {
      return h.panes;
    },
  },
  minimizedPaneIds: () => h.minimized,
  setLastSnippet: vi.fn((paneId: string, snippet: string, activityMs: number) => {
    const pane = h.panes[paneId];
    if (!pane) return;
    pane.lastSnippet = snippet;
    pane.lastActivityMs = activityMs;
  }),
}));

import { invoke } from "@tauri-apps/api/core";

import type { AgentKind } from "./agentKind";
import { setLastSnippet } from "../stores/runtimeLayoutStore";
import {
  __resetTerminalSnippetForTests,
  BACKEND_SNIPPET_TTL_MS,
  extractSnippet,
} from "./terminalSnippet";

const invokeMock = vi.mocked(invoke);
const setLastSnippetMock = vi.mocked(setLastSnippet);

/** What both minimize call sites do: extract, store, minimize — in one tick. */
function minimize(paneId: string, sessionId: string, kind: AgentKind = "claude-code"): string {
  h.panes[paneId] = {
    id: paneId,
    tabs: [{ id: `${paneId}-tab`, sessionId }],
    activeTabId: `${paneId}-tab`,
    lastActivityMs: 1,
  };
  const snippet = extractSnippet(sessionId, kind);
  setLastSnippet(paneId, snippet, 5_000);
  h.minimized.add(paneId);
  setLastSnippetMock.mockClear();
  return snippet;
}

function backend(responses: {
  history?: string | null | Error;
  text?: { normal: string; alternate: string | null } | Error;
}): void {
  invokeMock.mockImplementation(async (cmd: string, args?: unknown) => {
    if (cmd === "terminal_capture_history") {
      if (responses.history instanceof Error) throw responses.history;
      return responses.history ?? null;
    }
    if (cmd === "terminal_capture_text") {
      if (responses.text instanceof Error) throw responses.text;
      if (!responses.text) return [];
      const ids = (args as { sessionIds: string[] }).sessionIds;
      return [{ sessionId: ids[0], matches: [], ...responses.text }];
    }
    throw new Error(`unexpected ${cmd}`);
  });
}

const flush = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(() => {
  invokeMock.mockReset();
  setLastSnippetMock.mockClear();
  __resetTerminalSnippetForTests();
  h.panes = {};
  h.minimized = new Set();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("extractSnippet", () => {
  it("reads the bottom of the tmux pane and fills the minimized pane when it lands", async () => {
    backend({
      history:
        "$ claude\n" +
        "\x1b[1m⏺ Fixed the parser\x1b[0m, see \x1b]8;;https://example.com\x1b\\the PR\x1b]8;;\x1b\\\n" +
        "\x1b[2m╰──────────╯\x1b[0m\n" +
        "\n",
    });

    expect(minimize("p1", "native")).toBe("");
    await flush();

    expect(invokeMock.mock.calls).toEqual([
      ["terminal_capture_history", { sessionId: "native", lines: 150 }],
    ]);
    expect(setLastSnippetMock).toHaveBeenCalledWith("p1", "⏺ Fixed the parser, see the PR", 5_000);
    expect(h.panes.p1.lastSnippet).toBe("⏺ Fixed the parser, see the PR");
  });

  it("uses the alternate-screen frame, not the history under it", async () => {
    backend({
      history: null,
      text: {
        normal: "$ opencode\n",
        alternate: "┌────────────┐\n│ sidebar    │\nBuild: refactor complete\n└────────────┘\n",
      },
    });

    minimize("p1", "native-alt", "opencode");
    await flush();
    expect(h.panes.p1.lastSnippet).toBe("Build: refactor complete");
    expect(invokeMock.mock.calls).toEqual([
      ["terminal_capture_history", { sessionId: "native-alt", lines: 150 }],
      ["terminal_capture_text", { sessionIds: ["native-alt"], lines: 150 }],
    ]);
  });

  it("degrades to no text when the backend fails, without throwing", async () => {
    backend({ history: new Error("session gone") });

    expect(minimize("p1", "native")).toBe("");
    await flush();
    expect(setLastSnippetMock).not.toHaveBeenCalled();
    expect(h.panes.p1.lastSnippet).toBe("");

    backend({ history: null, text: new Error("tmux gone") });
    expect(minimize("p2", "other")).toBe("");
    await flush();
    expect(setLastSnippetMock).not.toHaveBeenCalled();
    expect(h.panes.p2.lastSnippet).toBe("");
  });

  it("finds a shell's last command in its tmux history", async () => {
    backend({
      history:
        "\x1b[32m~/raum\x1b[0m \x1b[1m❯\x1b[0m cargo test -p raum-core\n" +
        "test result: ok. 12 passed\n" +
        "\x1b[32m~/raum\x1b[0m \x1b[1m❯\x1b[0m \n",
    });

    minimize("p1", "shell", "shell");
    await flush();
    expect(h.panes.p1.lastSnippet).toBe("cargo test -p raum-core");
    expect(invokeMock.mock.calls).toEqual([
      ["terminal_capture_history", { sessionId: "shell", lines: 150 }],
    ]);
  });

  it("answers nothing for a pane without a session, and asks nobody", async () => {
    expect(extractSnippet(null, "claude-code")).toBe("");
    expect(extractSnippet(undefined, "shell")).toBe("");
    await flush();
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("does not overwrite a snippet that changed while the read was in flight", async () => {
    backend({ history: "> late text\n" });

    minimize("p1", "native");
    h.panes.p1.lastSnippet = "newer";
    await flush();

    expect(setLastSnippetMock).not.toHaveBeenCalled();
    expect(h.panes.p1.lastSnippet).toBe("newer");
  });

  it("answers from a fresh backend read synchronously, then reads again once it is old", async () => {
    backend({ history: "> first\n" });
    let now = 1_000_000;
    vi.spyOn(Date, "now").mockImplementation(() => now);

    expect(extractSnippet("native", "claude-code")).toBe("");
    await flush();
    now += BACKEND_SNIPPET_TTL_MS - 1;
    expect(extractSnippet("native", "claude-code")).toBe("> first");
    expect(invokeMock).toHaveBeenCalledTimes(1);

    now += 1;
    expect(extractSnippet("native", "claude-code")).toBe("");
    await flush();
    expect(invokeMock).toHaveBeenCalledTimes(2);
  });
});
