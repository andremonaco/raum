import { describe, expect, it } from "vitest";

import {
  describeRequest,
  isReplyable,
  requestSentence,
  type RequestDescription,
} from "./harnessRequest";

const permission = (action: string, detail = ""): RequestDescription => ({
  kind: "permission",
  action,
  detail,
});

const command = (detail: string): RequestDescription => ({
  ...permission("wants to run a command", detail),
  command: true,
});

describe("describeRequest", () => {
  it("words Claude Code's own dialogs instead of naming the tool", () => {
    expect(
      describeRequest({
        tool_name: "AskUserQuestion",
        tool_input: {
          questions: [
            { question: "Which layout should the banner use?", header: "Banner", options: [] },
            { question: "Buttons on plans?", header: "Buttons", options: [] },
          ],
        },
      }),
    ).toEqual({
      kind: "question",
      action: "has a question",
      detail: "Which layout should the banner use? (+1 more)",
    });

    expect(
      describeRequest({
        tool_name: "ExitPlanMode",
        tool_input: { plan: "\n# Plan: smarter notifications\n\n## Context\n…" },
      }),
    ).toEqual({
      kind: "plan",
      action: "wants to exit plan mode",
      detail: "Plan: smarter notifications",
    });

    expect(describeRequest({ tool_name: "EnterPlanMode", tool_input: {} })).toEqual(
      permission("wants to enter plan mode"),
    );
  });

  it("reads the subject of a Claude Code tool call", () => {
    expect(
      describeRequest({
        tool_name: "Bash",
        tool_input: { command: "rm -rf node_modules\necho done", description: "cleanup" },
      }),
    ).toEqual(command("rm -rf node_modules"));

    expect(
      describeRequest({
        tool_name: "Edit",
        tool_input: { file_path: "/repo/src/main.rs", old_string: "a", new_string: "b" },
      }),
    ).toEqual(permission("wants to edit a file", "/repo/src/main.rs"));

    expect(
      describeRequest({
        tool_name: "NotebookEdit",
        tool_input: { notebook_path: "/repo/a.ipynb" },
      }),
    ).toEqual(permission("wants to edit a file", "/repo/a.ipynb"));
    expect(
      describeRequest({ tool_name: "Write", tool_input: { file_path: "/repo/new.ts" } }),
    ).toEqual(permission("wants to write a file", "/repo/new.ts"));
    expect(describeRequest({ tool_name: "Grep", tool_input: { pattern: "TODO" } })).toEqual(
      permission("wants to search files", "TODO"),
    );
    expect(
      describeRequest({ tool_name: "WebFetch", tool_input: { url: "https://x.dev", prompt: "?" } }),
    ).toEqual(permission("wants to fetch a web page", "https://x.dev"));
    expect(describeRequest({ tool_name: "WebSearch", tool_input: { query: "tauri v2" } })).toEqual(
      permission("wants to search the web", "tauri v2"),
    );
    expect(
      describeRequest({ tool_name: "Task", tool_input: { description: "Map the hooks" } }),
    ).toEqual(permission("wants to start a subagent", "Map the hooks"));
    expect(describeRequest({ tool_name: "Skill", tool_input: { skill: "raum" } })).toEqual(
      permission("wants to use a skill", "raum"),
    );
  });

  it("names the MCP server and keeps the tool as the detail", () => {
    expect(
      describeRequest({ tool_name: "mcp__plugin_figma_figma__get_design_context", tool_input: {} }),
    ).toEqual(permission("wants to use figma", "get_design_context"));
    expect(describeRequest({ tool_name: "mcp__claude_ai_Gmail__send", tool_input: {} })).toEqual(
      permission("wants to use Gmail", "send"),
    );
    expect(describeRequest({ tool_name: "mcp__context7__resolve", tool_input: {} })).toEqual(
      permission("wants to use context7", "resolve"),
    );
  });

  it("says which tool an unknown one is", () => {
    expect(
      describeRequest({ tool_name: "FancyTool", tool_input: { description: "does things" } }),
    ).toEqual(permission("wants to use FancyTool", "does things"));
  });

  it("reads Codex approvals from hooks, notify and OSC 9", () => {
    expect(
      describeRequest({
        tool_name: "apply_patch",
        tool_input: {
          command: "*** Begin Patch\n*** Update File: crates/raum-core/src/lib.rs\n@@\n-a\n+b\n",
        },
      }),
    ).toEqual(permission("wants to edit a file", "crates/raum-core/src/lib.rs"));

    expect(
      describeRequest({
        tool_name: "apply_patch",
        tool_input: {
          command:
            "*** Begin Patch\n*** Update File: a.rs\n@@\n*** Add File: b.rs\n+x\n*** Delete File: c.rs\n",
        },
      }),
    ).toEqual(permission("wants to edit 3 files", "a.rs"));

    expect(
      describeRequest({
        tool_name: "Bash",
        tool_input: { command: "cargo test", description: "network-access https://x" },
      }),
    ).toEqual(permission("wants network access", "https://x"));

    expect(describeRequest({ type: "approval-requested" })).toEqual(
      permission("needs your approval"),
    );
    expect(describeRequest("approval-requested: shell tool cargo build")).toEqual(
      permission("needs your approval", "shell tool cargo build"),
    );
  });

  it("composes an OpenCode request from permission + metadata", () => {
    expect(
      describeRequest({
        id: "per_1",
        permission: "bash",
        patterns: ["rm *"],
        metadata: { command: "rm -f /tmp/x" },
      }),
    ).toEqual(command("rm -f /tmp/x"));

    expect(
      describeRequest({
        permission: "edit",
        patterns: ["src/a.ts"],
        metadata: { filepath: "/r/a.ts" },
      }),
    ).toEqual(permission("wants to edit a file", "/r/a.ts"));

    // `metadata` is `{}` for read/glob/grep — fall back to the patterns.
    expect(describeRequest({ permission: "read", patterns: ["/etc/hosts"], metadata: {} })).toEqual(
      permission("wants to read a file", "/etc/hosts"),
    );

    expect(
      describeRequest({ permission: "external_directory", patterns: ["/tmp/*"], metadata: {} }),
    ).toEqual(permission("wants to work outside the project", "/tmp/*"));
  });

  it("reads questions that have no tool call", () => {
    expect(
      describeRequest({
        id: "que_1",
        sessionID: "ses_1",
        questions: [{ question: "Deploy to staging?", header: "Deploy", options: [] }],
      }),
    ).toEqual({ kind: "question", action: "has a question", detail: "Deploy to staging?" });

    expect(
      describeRequest({
        hook_event_name: "Notification",
        notification_type: "elicitation_dialog",
        message: "Sign in to Linear",
      }),
    ).toEqual({ kind: "question", action: "needs input", detail: "Sign in to Linear" });

    // raum's own screen reading of a dialog.
    expect(
      describeRequest({
        tool_name: "Prompt",
        tool_input: { description: "Do you want to proceed?" },
      }),
    ).toEqual({ kind: "question", action: "needs you", detail: "Do you want to proceed?" });
  });

  it("never throws on malformed payloads", () => {
    const fallback = { kind: "question", action: "needs you", detail: "" };
    expect(describeRequest(null)).toEqual(fallback);
    expect(describeRequest(undefined)).toEqual(fallback);
    expect(describeRequest(42)).toEqual(fallback);
    expect(describeRequest({})).toEqual(fallback);
    expect(describeRequest({ tool_name: 42, tool_input: "nope" })).toEqual(fallback);
    expect(
      describeRequest({ tool_name: "AskUserQuestion", tool_input: { questions: "?" } }),
    ).toEqual({ kind: "question", action: "has a question", detail: "" });
    expect(describeRequest({ permission: "bash", metadata: null, patterns: "not-array" })).toEqual(
      permission("wants to run a command"),
    );
  });

  it("truncates a long detail to 80 chars, a command to 200", () => {
    const { detail } = describeRequest({
      tool_name: "Edit",
      tool_input: { file_path: "x".repeat(200) },
    });
    expect(detail).toHaveLength(80);
    expect(detail.endsWith("…")).toBe(true);

    const long = describeRequest({
      tool_name: "Bash",
      tool_input: { command: "x".repeat(300) },
    });
    expect(long.detail).toHaveLength(200);
    expect(long.detail.endsWith("…")).toBe(true);

    const q = describeRequest({
      tool_name: "AskUserQuestion",
      tool_input: { questions: [{ question: "y".repeat(200) }, { question: "z" }] },
    });
    expect(q.detail).toHaveLength(80);
    expect(q.detail.endsWith("… (+1 more)")).toBe(true);
  });
});

describe("requestSentence / isReplyable", () => {
  it("names the harness", () => {
    const d = describeRequest({ tool_name: "ExitPlanMode", tool_input: { plan: "# P" } });
    expect(requestSentence("claude-code", d)).toBe("Claude wants to exit plan mode");
    expect(requestSentence("codex", permission("wants to run a command"))).toBe(
      "Codex wants to run a command",
    );
    expect(requestSentence("opencode", permission("wants to read a file"))).toBe(
      "OpenCode wants to read a file",
    );
    expect(requestSentence("nope" as never, permission("wants to read a file"))).toBe(
      "The agent wants to read a file",
    );
  });

  it("offers Allow / Deny only on a permission", () => {
    expect(isReplyable(permission("wants to run a command"))).toBe(true);
    expect(isReplyable({ kind: "question", action: "has a question", detail: "" })).toBe(false);
    expect(isReplyable({ kind: "plan", action: "wants to exit plan mode", detail: "" })).toBe(
      false,
    );
  });
});
