import { describe, it, expect, beforeEach, vi } from "vitest";

// Stub out the Tauri runtime surface the notification center touches.
// These modules aren't resolvable under vitest/jsdom, and we want every
// IPC to be a spy so we can assert on the payloads. Note that
// `tauri-plugin-notification` is GONE — all OS notification dispatch
// flows through the Rust `notifications_send` command via `invoke()`,
// so its calls land in `mockInvoke` like every other backend command.
const mockInvoke = vi.fn();
const listenHandlers = new Map<string, (ev: { payload: unknown }) => void>();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => mockInvoke(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi
    .fn()
    .mockImplementation(async (event: string, cb: (ev: { payload: unknown }) => void) => {
      listenHandlers.set(event, cb);
      return () => {
        listenHandlers.delete(event);
      };
    }),
}));
// `startNotificationCenter` seeds + subscribes to window focus. Stub the
// window API so it resolves under jsdom; the focus tests drive the signal
// directly via `__setWindowFocusedForTests` instead.
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isFocused: async () => false,
    onFocusChanged: async () => () => {},
  }),
}));
// `githubAttention` reaches for the opener plugin when a row is activated.
const mockOpenUrl = vi.fn();
vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: (...args: unknown[]) => mockOpenUrl(...args),
}));

import {
  __clearPendingPermissionForTests,
  __handleAgentStateChangedForTests,
  __handleGithubDeploymentTransitionForTests,
  __handleGithubPrTransitionForTests,
  __handleNotificationEventForTests,
  __handlePermissionExpiredForTests,
  __handlePermissionResolvedForTests,
  __handleSessionRemovedForTests,
  __resetNotificationCenterForTests,
  __setWindowFocusedForTests,
  badgeMode,
  clearPendingPermission,
  ensureNotificationPermission,
  pendingPermissionCount,
  pendingPermissionForSession,
  pendingRequestForSession,
  startNotificationCenter,
  syncDockBadge,
} from "./notificationCenter";
import { githubAttention } from "./githubAttention";
import { closeDoppelInbox, doppelInbox } from "./doppel";
import type { DeploymentEnv, PrTransitionKind, PullRequest } from "./githubTypes";
import { __resetProjectStoreForTests, upsertProject } from "../stores/projectStore";
import { __resetTerminalStoreForTests, upsertTerminal } from "../stores/terminalStore";
import type { AgentKind } from "../stores/agentStore";

function seedProject(slug: string, name: string, sigil: string): void {
  upsertProject({
    slug,
    name,
    color: "#000000",
    sigil,
    rootPath: `/tmp/${slug}`,
    inRepoSettings: false,
    hasRaumToml: false,
    hidden: false,
  });
}

function seedSession(sessionId: string, kind: AgentKind, projectSlug: string | null): void {
  upsertTerminal({
    session_id: sessionId,
    project_slug: projectSlug,
    worktree_id: null,
    kind,
    created_unix: 0,
  });
}

function lastDockBadgeCall(): number | undefined {
  const calls = mockInvoke.mock.calls.filter((c) => c[0] === "set_dock_badge");
  if (calls.length === 0) return undefined;
  const last = calls[calls.length - 1];
  const args = last[1] as { count: number } | undefined;
  return args?.count;
}

interface SendArgs {
  title: string;
  body: string;
  sessionId?: string | null;
  kind?: "done" | "needs_input";
  requestId?: string | null;
}

interface ClearArgs {
  sessionId: string;
  kinds: Array<"done" | "needs_input">;
}

function sendCalls(): SendArgs[] {
  return mockInvoke.mock.calls
    .filter((c) => c[0] === "notifications_send")
    .map((c) => (c[1] as { args: SendArgs }).args);
}

function clearCalls(): ClearArgs[] {
  return mockInvoke.mock.calls
    .filter((c) => c[0] === "notifications_clear")
    .map((c) => (c[1] as { args: ClearArgs }).args);
}

describe("notification center", () => {
  beforeEach(async () => {
    listenHandlers.clear();
    mockInvoke.mockReset();
    mockInvoke.mockResolvedValue(undefined);
    __resetNotificationCenterForTests();
    __resetProjectStoreForTests();
    __resetTerminalStoreForTests();
    seedProject("raum", "raum", "α");
    await ensureNotificationPermission();
  });

  it("defaults to all_unread badge mode", () => {
    expect(badgeMode()).toBe("all_unread");
  });

  it("adds to pendingPermissionCount on notification events", async () => {
    expect(pendingPermissionCount()).toBe(0);
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-1",
      request_id: "req-1",
      permission_key: "req-1",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(1);

    // A second distinct request increments again.
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-2",
      request_id: "req-2",
      permission_key: "req-2",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(2);

    // Duplicate request id is a no-op.
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-1",
      request_id: "req-1",
      permission_key: "req-1",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(2);
    expect(sendCalls()).toHaveLength(2);
  });

  it("fires an OS notification for permission requests", async () => {
    seedProject("raum", "raum", "◆");
    seedSession("codex-1", "codex", "raum");
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "codex-1",
      request_id: "req-codex-1",
      permission_key: "codex-1",
      payload: { tool_name: "Bash", tool_input: { command: "cargo test" } },
    });
    expect(pendingPermissionCount()).toBe(1);
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    // The command is the body; the harness its sentence named is in the title.
    expect(calls[0]).toMatchObject({
      title: "◆ raum · Codex",
      body: "$ cargo test",
      sessionId: "codex-1",
      requestId: "req-codex-1",
    });
  });

  it("words a plan to approve and leaves Allow / Deny off its banner", async () => {
    seedProject("raum", "raum", "◆");
    seedSession("claude-plan", "claude-code", "raum");
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "claude-plan",
      request_id: "req-plan",
      permission_key: "req-plan",
      payload: {
        tool_name: "ExitPlanMode",
        tool_input: { plan: "# Plan: smarter notifications\n\n## Context" },
      },
    });
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      title: "◆ raum",
      body: "Claude wants to exit plan mode\nPlan: smarter notifications",
      sessionId: "claude-plan",
      requestId: null,
    });
    // Still counted as waiting on the user, just not answerable from raum.
    expect(pendingPermissionCount()).toBe(1);
  });

  it("words a question and leaves Allow / Deny off its banner", async () => {
    seedSession("claude-ask", "claude-code", "raum");
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "claude-ask",
      request_id: "req-ask",
      permission_key: "req-ask",
      payload: {
        tool_name: "AskUserQuestion",
        tool_input: { questions: [{ question: "Which layout?", header: "Layout", options: [] }] },
      },
    });
    expect(sendCalls()[0]).toMatchObject({
      body: "Claude has a question\nWhich layout?",
      requestId: null,
    });
  });

  it("shows what a session waits on even without a reply token", async () => {
    await __handleNotificationEventForTests({
      harness: "opencode",
      event: "Notification",
      source: "opencode-sse",
      session_id: "s-question",
      permission_key: "question:s-question",
      payload: { questions: [{ question: "Deploy to staging?", header: "Deploy" }] },
    });
    expect(pendingPermissionForSession("s-question")).toBeUndefined();
    expect(pendingRequestForSession("s-question")).toMatchObject({
      permissionKey: "question:s-question",
      requestId: null,
    });
    expect(sendCalls()[0]).toMatchObject({ body: "OpenCode has a question\nDeploy to staging?" });

    // A replyable request outranks it: that is what Allow / Deny answer.
    await __handleNotificationEventForTests({
      harness: "opencode",
      event: "PermissionRequest",
      session_id: "s-question",
      request_id: "per_1",
      permission_key: "per_1",
      payload: { permission: "bash", metadata: { command: "ls" } },
    });
    expect(pendingRequestForSession("s-question")?.permissionKey).toBe("per_1");
  });

  it("exposes the replyable pending request for the rail", async () => {
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-rail",
      request_id: "req-rail",
      permission_key: "req-rail",
      payload: { tool_name: "Bash", tool_input: { command: "rm -rf /tmp/x" } },
    });
    const pending = pendingPermissionForSession("s-rail");
    expect(pending).toMatchObject({
      permissionKey: "req-rail",
      sessionId: "s-rail",
      requestId: "req-rail",
      harness: "claude-code",
    });
    expect(pending?.receivedAt).toBeGreaterThan(0);

    // Observation-only requests (no reply token) are not offered as rows.
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "s-observe",
      permission_key: "obs-1",
      payload: { tool_name: "Bash" },
    });
    expect(pendingPermissionForSession("s-observe")).toBeUndefined();

    clearPendingPermission("req-rail");
    expect(pendingPermissionForSession("s-rail")).toBeUndefined();
    // Idempotent: a duplicate clear (double click) is a no-op.
    clearPendingPermission("req-rail");
    expect(pendingPermissionCount()).toBe(1);
  });

  it("fires OS notifications when an agent transitions to waiting", async () => {
    seedSession("s-1", "claude-code", "raum");
    __handleAgentStateChangedForTests({
      session_id: "s-1",
      harness: "claude-code",
      from: "working",
      to: "waiting",
    });
    await Promise.resolve();
    await Promise.resolve();
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      title: "α raum",
      body: "Claude needs you.",
      sessionId: "s-1",
    });
  });

  it("fires OS notifications when an agent completes", async () => {
    seedSession("s-2", "codex", "raum");
    __handleAgentStateChangedForTests({
      session_id: "s-2",
      harness: "codex",
      from: "working",
      to: "completed",
    });
    await Promise.resolve();
    await Promise.resolve();
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      title: "α raum",
      body: "Codex finished.",
      sessionId: "s-2",
    });
  });

  it("fires OS notifications when an agent errors out", async () => {
    seedSession("s-err", "claude-code", "raum");
    __handleAgentStateChangedForTests({
      session_id: "s-err",
      harness: "claude-code",
      from: "working",
      to: "errored",
    });
    await Promise.resolve();
    await Promise.resolve();
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      title: "α raum",
      body: "Claude errored.",
      sessionId: "s-err",
    });
  });

  it("falls back to an empty title when the session's project is unknown", async () => {
    // No seedSession call — terminalStore has no record for this session.
    __handleAgentStateChangedForTests({
      session_id: "orphan",
      harness: "codex",
      from: "working",
      to: "completed",
    });
    await Promise.resolve();
    await Promise.resolve();
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]).toMatchObject({
      title: "",
      body: "Codex finished.",
      sessionId: "orphan",
    });
  });

  it("suppresses banner + sound for a seeded (replayed) transition", async () => {
    // A completion the user already saw before a webview reload is replayed
    // as a `seeded` transition on boot — it must not re-fire a banner or the
    // done sound. Give `config_get` a real sound so the only reason nothing
    // plays is the seed suppression, not a missing sound path.
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "config_get") return { notifications: { sound: "/tmp/ding.wav" } };
      return undefined;
    });
    seedSession("seed-done", "codex", "raum");
    __handleAgentStateChangedForTests({
      session_id: "seed-done",
      harness: "codex",
      from: "idle",
      to: "completed",
      seeded: true,
    });
    // Flush every queued microtask (dispatch chain + sound + banner invokes).
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    expect(sendCalls()).toHaveLength(0);
    const soundCalls = mockInvoke.mock.calls.filter((c) => c[0] === "notifications_play_sound");
    expect(soundCalls).toHaveLength(0);
  });

  it("still dispatches banner + sound for the same transition without seeded", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "config_get") return { notifications: { sound: "/tmp/ding.wav" } };
      return undefined;
    });
    seedSession("live-done", "codex", "raum");
    __handleAgentStateChangedForTests({
      session_id: "live-done",
      harness: "codex",
      from: "idle",
      to: "completed",
    });
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    expect(sendCalls()).toHaveLength(1);
    expect(sendCalls()[0]).toMatchObject({ sessionId: "live-done", kind: "done" });
    const soundCalls = mockInvoke.mock.calls.filter((c) => c[0] === "notifications_play_sound");
    expect(soundCalls).toHaveLength(1);
  });

  it("suppresses the OS banner for waiting while the window is focused", async () => {
    seedSession("focus-wait", "claude-code", "raum");
    __setWindowFocusedForTests(true);
    __handleAgentStateChangedForTests({
      session_id: "focus-wait",
      harness: "claude-code",
      from: "working",
      to: "waiting",
    });
    await Promise.resolve();
    await Promise.resolve();
    // In-app Attention rail covers the focused case — no OS banner.
    expect(sendCalls()).toHaveLength(0);
  });

  it("suppresses the OS banner for done/errored while the window is focused", async () => {
    __setWindowFocusedForTests(true);
    __handleAgentStateChangedForTests({
      session_id: "focus-done",
      harness: "codex",
      from: "working",
      to: "completed",
    });
    await Promise.resolve();
    await Promise.resolve();
    expect(sendCalls()).toHaveLength(0);
  });

  it("suppresses the OS banner for permission requests while focused but keeps the badge accurate", async () => {
    __setWindowFocusedForTests(true);
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "focus-perm",
      permission_key: "focus-perm",
      payload: { tool_name: "shell" },
    });
    // The pending-permission counter still increments (drives the badge)…
    expect(pendingPermissionCount()).toBe(1);
    // …but the OS banner is suppressed in favour of the in-app rail.
    expect(sendCalls()).toHaveLength(0);
  });

  it("decrements pendingPermissionCount when a request is cleared", async () => {
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-1",
      request_id: "req-1",
      permission_key: "req-1",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(1);

    __clearPendingPermissionForTests("req-1");
    expect(pendingPermissionCount()).toBe(0);

    // Clearing an unknown id is a no-op.
    __clearPendingPermissionForTests("req-does-not-exist");
    expect(pendingPermissionCount()).toBe(0);
  });

  it("keeps pending permissions when the session leaves waiting", async () => {
    // A session leaving `waiting` is per-session; requests are per-request.
    // Answering one of two parallel prompts demotes the session while the
    // other is still parked and blocking the harness — dropping it here
    // would hide a live prompt from the Critical badge. Individual entries
    // are cleared by their own authority (a reply, or `permission-expired`).
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-1",
      request_id: "req-1",
      permission_key: "req-1",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(1);

    __handleAgentStateChangedForTests({
      session_id: "s-1",
      harness: "claude-code",
      from: "waiting",
      to: "working",
    });
    expect(pendingPermissionCount()).toBe(1);

    clearPendingPermission("req-1");
    expect(pendingPermissionCount()).toBe(0);
  });

  it("drops observation-only permissions when the session leaves waiting", async () => {
    // No reply token ⇒ nothing is parked, so neither a reply nor an expiry
    // will ever clear it. The session leaving `waiting` is its only signal.
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "codex-osc",
      request_id: null,
      permission_key: "codex-osc",
      payload: null,
    });
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "codex-osc",
      request_id: "req-live",
      permission_key: "req-live",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(2);

    __handleAgentStateChangedForTests({
      session_id: "codex-osc",
      harness: "codex",
      from: "waiting",
      to: "working",
    });
    // The replyable one stays (its own reply / expiry clears it).
    expect(pendingPermissionCount()).toBe(1);
    expect(pendingPermissionForSession("codex-osc")?.requestId).toBe("req-live");
  });

  it("dismisses the OS banner when a request expires unanswered", async () => {
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-exp",
      request_id: "req-exp",
      permission_key: "req-exp",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(1);

    // The banner carries armed Allow/Deny actions — an expired request must
    // take its banner with it, not leave a tappable trigger behind.
    __handlePermissionExpiredForTests({ session_id: "s-exp", permission_key: "req-exp" });
    expect(pendingPermissionCount()).toBe(0);
    expect(clearCalls()).toEqual([{ sessionId: "s-exp", kinds: ["needs_input"] }]);
  });

  it("shows only the live request after an earlier one was answered elsewhere", async () => {
    // Request A is answered outside the webview (harness TUI, OS banner
    // action); the backend reports it. The next request must be the one the
    // session offers — not A's stale Allow/Deny ahead of it.
    for (const rid of ["req-old", "req-new"]) {
      await __handleNotificationEventForTests({
        harness: "claude-code",
        event: "PermissionRequest",
        session_id: "s-seq",
        request_id: rid,
        permission_key: rid,
        payload: null,
      });
      if (rid === "req-old") {
        expect(pendingPermissionForSession("s-seq")?.requestId).toBe("req-old");
        __handlePermissionResolvedForTests({ session_id: "s-seq", permission_key: "req-old" });
        expect(pendingPermissionForSession("s-seq")).toBeUndefined();
      }
    }
    expect(pendingPermissionCount()).toBe(1);
    expect(pendingPermissionForSession("s-seq")?.requestId).toBe("req-new");
  });

  it("a screen-read prompt stands in only until the harness reports the request", async () => {
    const screen = {
      harness: "claude-code" as const,
      event: "PermissionRequest",
      session_id: "s-scr",
      request_id: null,
      permission_key: "screen:s-scr",
      payload: { tool_name: "Prompt", tool_input: { description: "Do you want to proceed?" } },
    };
    const hook = { ...screen, request_id: "req-h", permission_key: "req-h", payload: null };

    await __handleNotificationEventForTests(screen);
    expect(pendingPermissionCount()).toBe(1);
    // Nothing to reply to: the rail offers focus only.
    expect(pendingPermissionForSession("s-scr")).toBeUndefined();

    await __handleNotificationEventForTests(hook);
    expect(pendingPermissionCount()).toBe(1);
    expect(pendingPermissionForSession("s-scr")?.requestId).toBe("req-h");

    // And the other way round: the screen adds nothing to a known request.
    await __handleNotificationEventForTests(screen);
    expect(pendingPermissionCount()).toBe(1);
  });

  it("clears pending permissions when the session is removed", async () => {
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "codex-1",
      permission_key: "codex-1",
      payload: null,
    });
    expect(pendingPermissionCount()).toBe(1);

    __handleSessionRemovedForTests("codex-1");
    expect(pendingPermissionCount()).toBe(0);
  });

  it("syncDockBadge dedupes against the previous value", () => {
    syncDockBadge(3);
    syncDockBadge(3);
    syncDockBadge(3);
    const calls = mockInvoke.mock.calls.filter((c) => c[0] === "set_dock_badge");
    expect(calls).toHaveLength(1);
    expect(lastDockBadgeCall()).toBe(3);
  });

  it("syncDockBadge floors negative / fractional counts to integers >= 0", () => {
    syncDockBadge(-5);
    expect(lastDockBadgeCall()).toBe(0);
    syncDockBadge(2.9);
    expect(lastDockBadgeCall()).toBe(2);
  });

  it("dedupes permission + waiting back-to-back into a single OS notification", async () => {
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "s-dedup",
      request_id: "req-d",
      permission_key: "req-d",
      payload: { tool_name: "bash" },
    });

    // Backend emits the follow-up `agent-state-changed` in the same loop
    // iteration — in tests we call it synchronously.
    __handleAgentStateChangedForTests({
      session_id: "s-dedup",
      harness: "claude-code",
      from: "working",
      to: "waiting",
    });

    // Let the async waiting dispatcher run.
    await Promise.resolve();
    await Promise.resolve();

    // Exactly one OS notification for the pair — the waiting dispatcher
    // was suppressed by the dedup gate so the user doesn't see two
    // banners for the same logical event.
    expect(sendCalls()).toHaveLength(1);
  });

  it("tags completed transitions with kind=done on the OS notification", async () => {
    __handleAgentStateChangedForTests({
      session_id: "done-1",
      harness: "codex",
      from: "working",
      to: "completed",
    });
    await Promise.resolve();
    await Promise.resolve();
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]?.kind).toBe("done");
    expect(calls[0]?.sessionId).toBe("done-1");
  });

  it("tags errored transitions with kind=done on the OS notification", async () => {
    __handleAgentStateChangedForTests({
      session_id: "err-1",
      harness: "claude-code",
      from: "working",
      to: "errored",
    });
    await Promise.resolve();
    await Promise.resolve();
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]?.kind).toBe("done");
  });

  it("tags waiting transitions with kind=needs_input on the OS notification", async () => {
    __handleAgentStateChangedForTests({
      session_id: "wait-1",
      harness: "claude-code",
      from: "working",
      to: "waiting",
    });
    await Promise.resolve();
    await Promise.resolve();
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]?.kind).toBe("needs_input");
  });

  it("tags permission-event notifications with kind=needs_input", async () => {
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "perm-1",
      permission_key: "perm-1",
      payload: { tool_name: "shell" },
    });
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]?.kind).toBe("needs_input");
  });

  it("dismisses needs_input OS notifications when the session leaves waiting", async () => {
    await __handleNotificationEventForTests({
      harness: "claude-code",
      event: "PermissionRequest",
      session_id: "leave-wait",
      request_id: "req-leave",
      permission_key: "req-leave",
      payload: null,
    });

    // The session resolved its waiting state — either the user answered
    // in the TUI or the harness moved on. The OS Notification Center
    // entry should be dismissed alongside the in-memory permission key.
    __handleAgentStateChangedForTests({
      session_id: "leave-wait",
      harness: "claude-code",
      from: "waiting",
      to: "working",
    });

    const clears = clearCalls();
    expect(clears).toHaveLength(1);
    expect(clears[0]).toEqual({ sessionId: "leave-wait", kinds: ["needs_input"] });
  });

  it("dismisses needs_input OS notifications when the session is removed", async () => {
    await __handleNotificationEventForTests({
      harness: "codex",
      event: "PermissionRequest",
      session_id: "rm-target",
      permission_key: "rm-target",
      payload: null,
    });

    __handleSessionRemovedForTests("rm-target");

    const clears = clearCalls();
    expect(clears).toHaveLength(1);
    expect(clears[0]).toEqual({ sessionId: "rm-target", kinds: ["needs_input"] });
  });

  it("forwards notifications:clicked events as terminal-focus-requested", async () => {
    // Pre-populate `notifications_check_authorization` so `startNotificationCenter` resolves.
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "notifications_check_authorization") {
        return {
          status: "granted",
          bundle_id: "de.raum.desktop",
          is_dev_mode: false,
          note: null,
        };
      }
      if (cmd === "config_get") {
        return { notifications: {} };
      }
      return undefined;
    });

    const dispose = await startNotificationCenter();
    const handler = listenHandlers.get("notifications:clicked");
    expect(handler).toBeDefined();

    const seen: string[] = [];
    const dom = (ev: Event) => {
      const detail = (ev as CustomEvent<{ sessionId: string }>).detail;
      seen.push(detail.sessionId);
    };
    window.addEventListener("terminal-focus-requested", dom);

    handler!({ payload: { sessionId: "click-target" } });
    expect(seen).toEqual(["click-target"]);

    // A doppel banner names a project: it opens the chat on that project
    // and focuses no session.
    handler!({ payload: { sessionId: "doppel:alpha" } });
    expect(seen).toEqual(["click-target"]);
    expect(doppelInbox().open).toBe(true);
    closeDoppelInbox();

    window.removeEventListener("terminal-focus-requested", dom);
    dispose();
  });
});

// ---------------------------------------------------------------------------
// GitHub transitions
// ---------------------------------------------------------------------------

function pullRequest(over: Partial<PullRequest> = {}): PullRequest {
  return {
    number: 412,
    title: "Fix the flaky bridge test",
    url: "https://github.com/acme/raum/pull/412",
    state: "OPEN",
    isDraft: false,
    author: "andre",
    baseRefName: "main",
    headRefName: "fix/flaky-bridge",
    headRefOid: "abc1234",
    reviewDecision: "APPROVED",
    mergeable: "MERGEABLE",
    mergeStateStatus: "CLEAN",
    checks: [],
    checksSummary: { total: 7, pass: 7, fail: 0, pending: 0, skipped: 0 },
    rollup: "pass",
    commitCount: 3,
    updatedAt: "2026-09-16T10:00:00Z",
    ...over,
  };
}

function prTransition(kind: PrTransitionKind, pr: PullRequest, path = "/tmp/raum/.raum/flaky") {
  return { path, kind, pr };
}

function deployment(over: Partial<DeploymentEnv> = {}): DeploymentEnv {
  return {
    environment: "staging",
    state: "FAILURE",
    bucket: "fail",
    ref: "main",
    sha: "abc1234",
    message: "deploy job exited 1",
    createdAt: "2026-09-16T10:00:00Z",
    updatedAt: "2026-09-16T10:05:00Z",
    environmentUrl: null,
    logUrl: "https://github.com/acme/raum/actions/runs/1",
    ...over,
  };
}

describe("github transitions", () => {
  beforeEach(async () => {
    listenHandlers.clear();
    mockInvoke.mockReset();
    mockInvoke.mockResolvedValue(undefined);
    mockOpenUrl.mockReset();
    __resetNotificationCenterForTests();
    __resetProjectStoreForTests();
    __resetTerminalStoreForTests();
    seedProject("raum", "raum", "α");
    await ensureNotificationPermission();
    mockInvoke.mockClear();
  });

  it("adds a rail row without an OS banner while raum is focused", () => {
    __setWindowFocusedForTests(true);
    __handleGithubPrTransitionForTests(prTransition("checks_passed", pullRequest()));

    const rows = githubAttention();
    expect(rows).toHaveLength(1);
    expect(rows[0]!.kind).toBe("pr");
    expect(rows[0]!.label).toBe("#412 ready to merge");
    expect(rows[0]!.sub).toBe("pr · approved · 7/7");
    expect(rows[0]!.bucket).toBe("pass");
    expect(sendCalls()).toHaveLength(0);
  });

  it("escalates to an OS banner while raum is backgrounded", () => {
    __setWindowFocusedForTests(false);
    __handleGithubPrTransitionForTests(prTransition("checks_passed", pullRequest()));

    expect(githubAttention()).toHaveLength(1);
    const calls = sendCalls();
    expect(calls).toHaveLength(1);
    expect(calls[0]!.title).toBe("#412 checks passed · 7/7");
    // The project leads the banner body — banners have no sigil to lean on.
    expect(calls[0]!.body).toBe("raum · fix/flaky-bridge · approved · ready to merge");
    // No session owns a PR banner, so an opportunistic clear can't hit it.
    expect(calls[0]!.sessionId).toBeNull();
  });

  it("names the first failing check and counts the failures", () => {
    __setWindowFocusedForTests(false);
    __handleGithubPrTransitionForTests(
      prTransition(
        "checks_failed",
        pullRequest({
          reviewDecision: "REVIEW_REQUIRED",
          rollup: "fail",
          checksSummary: { total: 7, pass: 5, fail: 1, pending: 1, skipped: 0 },
          checks: [
            {
              name: "clippy",
              bucket: "fail",
              url: null,
              workflow: "ci",
              startedAt: null,
              completedAt: null,
              description: null,
            },
          ],
        }),
      ),
    );

    const calls = sendCalls();
    expect(calls[0]!.title).toBe("#412 clippy failed");
    expect(calls[0]!.body).toBe("raum · fix/flaky-bridge · 1 of 7 failing");
    expect(githubAttention()[0]!.label).toBe("#412 checks failing");
  });

  it("keeps at most one live row per (path, kind)", () => {
    __setWindowFocusedForTests(true);
    const pr = pullRequest({ rollup: "fail" });
    __handleGithubPrTransitionForTests(prTransition("checks_failed", pr));
    __handleGithubPrTransitionForTests(prTransition("checks_failed", pr));

    expect(githubAttention()).toHaveLength(1);

    // A different PR is a different group and coexists.
    __handleGithubPrTransitionForTests(
      prTransition("checks_failed", pullRequest({ number: 401 }), "/tmp/raum/.raum/other"),
    );
    expect(githubAttention()).toHaveLength(2);
  });

  it("retires a checks-passed row when a later transition arrives", () => {
    __setWindowFocusedForTests(true);
    __handleGithubPrTransitionForTests(prTransition("checks_passed", pullRequest()));
    expect(githubAttention()).toHaveLength(1);

    __handleGithubPrTransitionForTests(prTransition("merged", pullRequest({ state: "MERGED" })));
    const rows = githubAttention();
    expect(rows).toHaveLength(1);
    expect(rows[0]!.label).toBe("#412 merged");
  });

  it("drops every row for a PR once it merges", () => {
    __setWindowFocusedForTests(true);
    __handleGithubPrTransitionForTests(
      prTransition("checks_failed", pullRequest({ rollup: "fail" })),
    );
    __handleGithubPrTransitionForTests(prTransition("changes_requested", pullRequest()));
    expect(githubAttention()).toHaveLength(2);

    __handleGithubPrTransitionForTests(prTransition("merged", pullRequest()));
    expect(githubAttention().map((r) => r.label)).toEqual(["#412 merged"]);
  });

  it("maps a failed deployment to a row, a banner and the log url", () => {
    __setWindowFocusedForTests(false);
    __handleGithubDeploymentTransitionForTests({
      slug: "raum",
      environment: "staging",
      bucket: "fail",
      env: deployment(),
    });

    const rows = githubAttention();
    expect(rows).toHaveLength(1);
    expect(rows[0]!.kind).toBe("deploy");
    expect(rows[0]!.label).toBe("staging deploy failed");
    expect(rows[0]!.sub).toBe("deploy · main");
    expect(rows[0]!.url).toBe("https://github.com/acme/raum/actions/runs/1");

    const calls = sendCalls();
    expect(calls[0]!.title).toBe("staging deploy failed");
    expect(calls[0]!.body).toBe("raum · deploy job exited 1");
  });

  it("prefers the environment url and dedupes per (slug, environment)", () => {
    __setWindowFocusedForTests(true);
    const base = {
      slug: "raum",
      environment: "prod",
      bucket: "pass" as const,
    };
    __handleGithubDeploymentTransitionForTests({
      ...base,
      env: deployment({
        environment: "prod",
        state: "ACTIVE",
        bucket: "pass",
        environmentUrl: "https://raum.example",
        updatedAt: "2026-09-16T11:00:00Z",
      }),
    });
    __handleGithubDeploymentTransitionForTests({
      ...base,
      env: deployment({
        environment: "prod",
        state: "ACTIVE",
        bucket: "pass",
        environmentUrl: "https://raum.example",
        updatedAt: "2026-09-16T12:00:00Z",
      }),
    });

    const rows = githubAttention();
    expect(rows).toHaveLength(1);
    expect(rows[0]!.label).toBe("prod deployed");
    expect(rows[0]!.url).toBe("https://raum.example");
  });

  it("registers both github listeners", async () => {
    mockInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === "notifications_check_authorization") {
        return { status: "granted", bundle_id: "de.raum.desktop", is_dev_mode: false, note: null };
      }
      if (cmd === "config_get") return { notifications: {} };
      return undefined;
    });

    const dispose = await startNotificationCenter();
    expect(listenHandlers.get("github-pr-transition")).toBeDefined();
    expect(listenHandlers.get("github-deployment-transition")).toBeDefined();
    dispose();
  });
});
