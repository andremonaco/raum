import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock("solid-sonner", () => ({ toast: { error: vi.fn() } }));

import { invoke } from "@tauri-apps/api/core";
import { toast } from "solid-sonner";

import { __resetTerminalStoreForTests, upsertTerminal } from "../stores/terminalStore";
import { pasteDroppedPaths, pasteModeForKind } from "./fileDrop";

describe("pasteModeForKind", () => {
  it("returns 'harness' for Claude Code", () => {
    expect(pasteModeForKind("claude-code")).toBe("harness");
  });

  it("returns 'harness' for Codex", () => {
    expect(pasteModeForKind("codex")).toBe("harness");
  });

  it("returns 'harness' for OpenCode", () => {
    expect(pasteModeForKind("opencode")).toBe("harness");
  });

  it("returns 'shell' for a shell pane", () => {
    expect(pasteModeForKind("shell")).toBe("shell");
  });

  it("returns 'shell' when the kind is unknown / missing", () => {
    expect(pasteModeForKind(undefined)).toBe("shell");
  });
});

describe("pasteDroppedPaths", () => {
  const invokeMock = vi.mocked(invoke);

  function session(sessionId: string, kind: "shell" | "claude-code" | "codex"): void {
    upsertTerminal({
      session_id: sessionId,
      project_slug: null,
      worktree_id: null,
      kind,
      created_unix: 0,
    });
  }

  /** Every `terminal-focus-requested` and `invoke` the calls in `run` made. */
  function record(run: () => void): unknown[] {
    const out: unknown[] = [];
    const onFocus = (e: Event): void => {
      out.push(["focus", (e as CustomEvent).detail]);
    };
    window.addEventListener("terminal-focus-requested", onFocus);
    invokeMock.mockImplementation(async (command: string, args?: unknown) => {
      out.push([command, args]);
      return undefined;
    });
    try {
      run();
    } finally {
      window.removeEventListener("terminal-focus-requested", onFocus);
    }
    return out;
  }

  afterEach(() => {
    document.body.innerHTML = "";
    __resetTerminalStoreForTests();
    invokeMock.mockReset();
    invokeMock.mockResolvedValue(undefined);
    vi.mocked(toast.error).mockClear();
    vi.restoreAllMocks();
  });

  it("focuses the pane, then pastes with the session kind's quoting", () => {
    session("raum-sh", "shell");
    session("raum-cc", "claude-code");
    const paths = ["/tmp/a file.png", "/tmp/b.txt"];
    expect(record(() => pasteDroppedPaths("raum-sh", paths))).toEqual([
      ["focus", { sessionId: "raum-sh" }],
      ["terminal_paste_paths", { sessionId: "raum-sh", paths, mode: "shell" }],
    ]);
    expect(record(() => pasteDroppedPaths("raum-cc", paths))).toEqual([
      ["focus", { sessionId: "raum-cc" }],
      ["terminal_paste_paths", { sessionId: "raum-cc", paths, mode: "harness" }],
    ]);
    // A session the store does not know is quoted like a shell.
    expect(record(() => pasteDroppedPaths("raum-unknown", paths))).toEqual([
      ["focus", { sessionId: "raum-unknown" }],
      ["terminal_paste_paths", { sessionId: "raum-unknown", paths, mode: "shell" }],
    ]);
  });

  it("does nothing without paths or a session", () => {
    expect(record(() => pasteDroppedPaths("raum-sh", []))).toEqual([]);
    expect(record(() => pasteDroppedPaths("", ["/tmp/x"]))).toEqual([]);
  });

  it("keeps the paths it was given, and survives a failed paste", async () => {
    session("raum-cc", "codex");
    const paths = ["/tmp/x"];
    const errors = vi.spyOn(console, "error").mockImplementation(() => undefined);
    invokeMock.mockRejectedValue(new Error("no session"));
    pasteDroppedPaths("raum-cc", paths);
    await vi.waitFor(() => expect(errors).toHaveBeenCalled());
    const sent = invokeMock.mock.calls[0][1] as { paths: string[] };
    expect(sent.paths).toEqual(paths);
    expect(sent.paths).not.toBe(paths);
    // Not a refusal the user can act on: no toast.
    expect(toast.error).not.toHaveBeenCalled();
  });

  it("tells the user when the backend refuses the drop, and pastes nothing", async () => {
    session("raum-sh", "shell");
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    invokeMock.mockRejectedValue("invalid: not pasted, 250 files at once (at most 200)");
    pasteDroppedPaths("raum-sh", ["/tmp/x"]);
    await vi.waitFor(() =>
      expect(toast.error).toHaveBeenCalledWith("Files not pasted", {
        description: "not pasted, 250 files at once (at most 200)",
      }),
    );
  });
});
