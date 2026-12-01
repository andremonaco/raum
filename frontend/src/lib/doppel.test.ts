import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

import {
  __resetDoppelForTests,
  __setDoppelViewForTests,
  configureDoppel,
  doppelActions,
  doppelArrivals,
  doppelItemForSession,
  doppelMark,
  doppelToastPick,
  doppelToastworthy,
  markDoppelSeen,
  performDoppelAction,
  doppelAge,
  doppelClosedLabel,
  doppelDraft,
  doppelEvidenceUrl,
  doppelFooter,
  doppelInline,
  doppelSkipLabel,
  setDoppelDraft,
  doppelLaunchPrompt,
  doppelOverview,
  doppelPresence,
  doppelPrStatus,
  doppelReceipt,
  doppelRecommendation,
  doppelStage,
  doppelStatusLine,
  doppelTempoLabel,
  doppelUsage,
  fixDoppelItem,
  runDoppelNow,
  sendToDoppel,
  startDoppelItem,
} from "./doppel";
import { NOW, doppelItem as item, doppelViewFixture as view } from "./doppel.testkit";

const spawns = (): { detail: Record<string, unknown>[]; stop: () => void } => {
  const detail: Record<string, unknown>[] = [];
  const onSpawn = (ev: Event) => detail.push((ev as CustomEvent).detail);
  window.addEventListener("raum:spawn-requested", onSpawn);
  return { detail, stop: () => window.removeEventListener("raum:spawn-requested", onSpawn) };
};

afterEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  __resetDoppelForTests();
});

describe("doppelLaunchPrompt", () => {
  it("ends with the claim marker the backend binds the session with", () => {
    const prompt = doppelLaunchPrompt(item());
    expect(prompt.startsWith("Add a test for retry backoff")).toBe(true);
    expect(prompt).toContain("Context: The agent said it did not run the e2e suite.");
    expect(prompt.endsWith("(doppel:ab12cd)")).toBe(true);
  });

  it("falls back to the title when there is no prompt", () => {
    expect(doppelLaunchPrompt(item({ prompt: "  ", why: "" }))).toBe(
      "Cover the retry path with a test\n\n\n(doppel:ab12cd)",
    );
  });
});

describe("startDoppelItem", () => {
  it("spawns the harness in the item's worktree and marks the item started", async () => {
    const s = spawns();
    await startDoppelItem({
      slug: "p",
      rootPath: "/repo",
      harness: "codex",
      item: item({ worktree: "/repo/.raum/feat" }),
    });
    s.stop();
    expect(s.detail).toHaveLength(1);
    expect(s.detail[0]).toMatchObject({
      kind: "codex",
      projectSlug: "p",
      worktreeId: "/repo/.raum/feat",
    });
    expect(invoke).toHaveBeenCalledWith("doppel_item_started", {
      projectSlug: "p",
      id: "ab12cd",
      harness: "codex",
      sessionId: null,
    });
  });

  it("uses the project root when the item names no worktree", async () => {
    const s = spawns();
    await startDoppelItem({ slug: "p", rootPath: "/repo", harness: "claude-code", item: item() });
    s.stop();
    expect(s.detail[0]?.worktreeId).toBe("/repo");
  });
});

describe("fixDoppelItem", () => {
  const plan = {
    branch: "doppel/upgrade-lodash-ab12cd",
    prompt: "Bump lodash.\n\n(doppel:ab12cd)",
    harness: "codex",
    model: { model: "gpt-6.2-sol" },
  };

  it("creates a worktree and starts the stronger agent in it in the background", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_plan") return plan;
      if (cmd === "worktree_create") return { path: "/repo-wt/doppel-upgrade" };
      if (cmd === "worktree_list") return [];
      if (cmd === "terminal_spawn_background") return "raum-codex-1-2";
      return null;
    });
    const s = spawns();
    expect(await fixDoppelItem("p", "ab12cd")).toBeNull();
    s.stop();

    const create = invoke.mock.calls.find((c) => c[0] === "worktree_create");
    expect(create?.[1]).toMatchObject({ projectSlug: "p", branch: plan.branch });
    // No pane is asked for: nothing on screen changes and focus stays put.
    expect(s.detail).toHaveLength(0);
    expect(invoke).toHaveBeenCalledWith("terminal_spawn_background", {
      projectSlug: "p",
      worktreeId: "/repo-wt/doppel-upgrade",
      kind: "codex",
      initialPrompt: plan.prompt,
      modelOverride: { model: "gpt-6.2-sol" },
    });
    // The session is known at once, so the card is bound to it exactly.
    expect(invoke).toHaveBeenCalledWith("doppel_item_started", {
      projectSlug: "p",
      id: "ab12cd",
      harness: "codex",
      sessionId: "raum-codex-1-2",
    });
  });

  it("reports a session that could not be started, and claims nothing", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_plan") return plan;
      if (cmd === "worktree_create") return { path: "/wt" };
      if (cmd === "terminal_spawn_background") throw "binary `codex` not found on PATH";
      return null;
    });
    expect(await fixDoppelItem("p", "ab12cd")).toBe("binary `codex` not found on PATH");
    expect(invoke.mock.calls.some((c) => c[0] === "doppel_item_started")).toBe(false);
  });

  it("launches nothing and reports why when the worktree cannot be created", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_plan") return plan;
      if (cmd === "worktree_create") throw new Error("branch already exists");
      if (cmd === "worktree_list") return [];
      return null;
    });
    const s = spawns();
    expect(await fixDoppelItem("p", "ab12cd")).toBe("branch already exists");
    s.stop();
    expect(s.detail).toHaveLength(0);
    expect(invoke.mock.calls.some((c) => c[0] === "doppel_item_started")).toBe(false);
  });

  it("writes a failure into the thread when asked to", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_plan") return plan;
      if (cmd === "worktree_create") throw new Error("disk full");
      return null;
    });
    expect(await fixDoppelItem("p", "ab12cd", { reportFailure: true })).toBe("disk full");
    expect(invoke).toHaveBeenCalledWith("doppel_dispatch_failed", {
      projectSlug: "p",
      id: "ab12cd",
      error: "disk full",
    });
  });

  it("reports a plan the backend refused", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_plan") throw "item is not open";
      return null;
    });
    expect(await fixDoppelItem("p", "ab12cd")).toBe("item is not open");
  });
});

describe("backend skips", () => {
  it("come back as values instead of throwing", async () => {
    invoke.mockRejectedValueOnce("already_running");
    expect(await runDoppelNow("p")).toBe("already_running");
    expect(await runDoppelNow("p")).toBeNull();
    invoke.mockRejectedValueOnce("daily_cap");
    expect(await sendToDoppel("p", "hi")).toBe("daily_cap");
    expect(invoke).toHaveBeenLastCalledWith("doppel_send", { projectSlug: "p", text: "hi" });
  });
});

describe("configureDoppel", () => {
  it("sends the whole settings object with the patch applied", async () => {
    await configureDoppel(view({ strongHarness: "codex", strongModel: "gpt-6.2-sol" }), {
      autoMergeDependabot: "patch",
    });
    expect(invoke).toHaveBeenCalledWith("doppel_configure", {
      settings: {
        research: "auto",
        fix: "ask",
        observe: "ask",
        autoMergeDependabot: "patch",
        heartbeatMinutes: 30,
        ideasDays: 7,
      },
      strongHarness: "codex",
      strongModel: "gpt-6.2-sol",
    });
  });

  it("does not pin the stronger harness when it merely follows the triage one", async () => {
    await configureDoppel(view(), { fix: "auto" });
    expect(invoke.mock.calls[0]?.[1]).toMatchObject({ strongHarness: null, strongModel: null });
  });
});

describe("presence and status", () => {
  it("maps the view onto the dot, and something new always wins", () => {
    expect(doppelPresence(undefined)).toBe("off");
    expect(doppelPresence(view({ enabled: false }))).toBe("off");
    expect(doppelPresence(view())).toBe("idle");
    expect(doppelPresence(view({ paused: true }))).toBe("paused");
    expect(doppelPresence(view({ running: true }))).toBe("thinking");
    expect(doppelPresence(view({ researching: ["ab12cd"] }))).toBe("thinking");
    // Doppel being busy must not hide that it has something for you.
    expect(doppelPresence(view({ unseen: 2, running: true }))).toBe("attention");
  });

  it("says in a few words what is going on", () => {
    expect(doppelStatusLine(view({ enabled: false }))).toBe("off");
    expect(doppelStatusLine(view())).toBe("all quiet");
    expect(doppelStatusLine(view({ items: [item()] }))).toBe("1 open");
    expect(doppelStatusLine(view({ unseen: 3 }))).toBe("3 new");
    expect(doppelStatusLine(view({ running: true }))).toBe("checking…");
    expect(doppelStatusLine(view({ researching: [""] }))).toBe("investigating…");
    expect(doppelStatusLine(view({ unseen: 2, running: true }))).toBe("2 new · checking…");
  });
});

describe("one Doppel for every project", () => {
  it("lets the dot speak for projects that are not on screen", () => {
    const here = view({ projectSlug: "a" });
    const busy = view({ projectSlug: "b", running: true });
    const news = view({ projectSlug: "c", unseen: 2 });
    expect(doppelOverview([here], "a")).toEqual({ presence: "idle", line: "all quiet", unseen: 0 });
    expect(doppelOverview([here, news], "a")).toEqual({
      presence: "attention",
      line: "all quiet · 2 new in other projects",
      unseen: 2,
    });
    // News anywhere wins over work anywhere.
    expect(doppelOverview([here, news, busy], "a").presence).toBe("attention");
    expect(doppelOverview([here, busy], "a").presence).toBe("thinking");
    expect(doppelOverview([view({ projectSlug: "a", unseen: 1 }), news], "a")).toMatchObject({
      line: "1 new · 2 new in other projects",
      unseen: 3,
    });
  });

  it("names the one card that needs the user, and counts when there are more", () => {
    const one = view({ projectSlug: "a", unseen: 1, items: [item({ title: "Fix red CI" })] });
    expect(doppelOverview([one], "a").line).toBe("Fix red CI");
    // Seen, still open: still the one thing that needs you.
    expect(doppelOverview([{ ...one, unseen: 0 }], "a").line).toBe("Fix red CI");
    expect(doppelOverview([{ ...one, running: true }], "a").line).toBe("Fix red CI · checking…");
    // Two new things (the card and a reply, say) stay a count.
    expect(doppelOverview([{ ...one, unseen: 2 }], "a").line).toBe("2 new");
    // Two cards, or a card being worked on next to one that is not.
    const two = view({
      projectSlug: "a",
      items: [item(), item({ id: "bbbbbb", title: "Other" })],
    });
    expect(doppelOverview([two], "a").line).toBe("2 open");
    const claimed = view({
      projectSlug: "a",
      items: [item({ title: "Only this" }), item({ id: "bbbbbb", status: "claimed" })],
    });
    expect(doppelOverview([claimed], "a").line).toBe("Only this");
    // A health check waiting for an answer needs the user as well.
    const asks = view({
      projectSlug: "a",
      items: [item()],
      knowledge: {
        facts: [],
        lastStudyMs: 0,
        probes: [
          {
            id: "p1",
            command: "fly status",
            purpose: "",
            status: "proposed",
            createdAtMs: 1,
            lastRunMs: 0,
            lastOutput: "",
          },
        ],
      },
    });
    expect(doppelOverview([asks], "a").line).toBe("1 open");
    // The inbox header keeps counting.
    expect(doppelStatusLine(one)).toBe("1 new");
  });

  it("says it cannot see some checks only when nothing more pressing is said", () => {
    const blind = { ci: "gh is not signed in" };
    expect(doppelOverview([view({ projectSlug: "a", blind })], "a").line).toBe(
      "all quiet · can't see 1 check",
    );
    // A card title or holding back wins.
    expect(
      doppelOverview([view({ projectSlug: "a", blind, items: [item({ title: "Fix it" })] })], "a")
        .line,
    ).toBe("Fix it");
    expect(
      doppelOverview(
        [view({ projectSlug: "a", blind, backingOff: true, planUsedPercent: 90 })],
        "a",
      ).line,
    ).toBe("all quiet · holding back (plan 90% used)");
    // Counts are not a title: still said next to them.
    const two = [item(), item({ id: "bbbbbb" })];
    expect(doppelOverview([view({ projectSlug: "a", blind, items: two })], "a").line).toBe(
      "2 open · can't see 1 check",
    );
  });

  it("says in the line when it is holding back for the plan", () => {
    const here = view({ projectSlug: "a", backingOff: true, planUsedPercent: 91 });
    expect(doppelOverview([here], "a").line).toBe("all quiet · holding back (plan 91% used)");
    expect(doppelOverview([{ ...here, planUsedPercent: null }], "a").line).toBe(
      "all quiet · holding back (plan nearly used)",
    );
    // Not when paused here — but a project elsewhere holding back still says so.
    expect(doppelOverview([{ ...here, paused: true }], "a").line).toBe("paused here");
    expect(
      doppelOverview([view({ projectSlug: "a" }), { ...here, projectSlug: "b" }], "a").line,
    ).toBe("all quiet · holding back (plan 91% used)");
  });

  it("is off only when it is off everywhere", () => {
    expect(doppelOverview([], "a")).toMatchObject({ presence: "off", line: "off" });
    expect(doppelOverview([view({ enabled: false })], "p").presence).toBe("off");
  });
});

describe("lifecycle stages", () => {
  it("places an item by the watch it came from, else by its kind", () => {
    expect(doppelStage(item({ watch: "ideas" }))).toBe("ideate");
    expect(doppelStage(item({ kind: "next" }))).toBe("plan");
    expect(doppelStage(item({ kind: "loose_end" }))).toBe("build");
    expect(doppelStage(item({ watch: "sessions", kind: "next" }))).toBe("plan");
    expect(doppelStage(item({ watch: "pull_requests" }))).toBe("review");
    expect(doppelStage(item({ watch: "security_alerts", kind: "risk" }))).toBe("ship");
    expect(doppelStage(item({ watch: "ci" }))).toBe("ship");
    expect(doppelStage(item({ watch: "deployments" }))).toBe("operate");
    expect(doppelStage(item({ watch: "issues" }))).toBe("operate");
  });
});

describe("doppelUsage", () => {
  it("shows checks, research, investigations, tokens and cost of Doppel's own runs", () => {
    expect(doppelUsage(view())).toBe("0/40 checks today");
    expect(
      doppelUsage(
        view({
          runsToday: 12,
          scoutsToday: 3,
          strongRunsToday: 2,
          tokensToday: 84_000,
          strongTokensToday: 1_260_000,
          costTodayUsd: 0.412,
        }),
      ),
    ).toBe("12/40 checks · 3 researched · 2/6 investigations · 1.3M tokens · $0.41 today");
    expect(doppelUsage(view({ runsToday: 1, dispatchedTokensToday: 2_400_000 }))).toBe(
      "1/40 checks · 2.4M in sessions it started today",
    );
    // What a harness last said about the plan, and when Doppel steps aside.
    expect(doppelUsage(view({ planUsedPercent: 29 }))).toBe("0/40 checks today · plan 29% used");
    expect(doppelUsage(view({ planUsedPercent: 91, backingOff: true }))).toBe(
      "holding back — your plan is 91% used · 0/40 checks today",
    );
    expect(doppelUsage(view({ runsToday: 1, tokensToday: 950, costTodayUsd: 0.004 }))).toBe(
      "1/40 checks · 950 tokens · $<0.01 today",
    );
  });
});

describe("text helpers", () => {
  it("splits backticked runs so commands render as code", () => {
    expect(doppelInline("run `fly status -a web` every beat")).toEqual([
      { code: false, text: "run " },
      { code: true, text: "fly status -a web" },
      { code: false, text: " every beat" },
    ]);
    expect(doppelInline("plain")).toEqual([{ code: false, text: "plain" }]);
    expect(doppelInline("")).toEqual([]);
  });

  it("finds the link in an evidence line", () => {
    expect(doppelEvidenceUrl("https://v2.tauri.app/release/tauri/v2.12.0 (security fix)")).toBe(
      "https://v2.tauri.app/release/tauri/v2.12.0",
    );
    expect(doppelEvidenceUrl("src/retry.rs:40")).toBeNull();
  });

  it("keeps an unsent message per project", () => {
    expect(doppelDraft("p")).toBe("");
    setDoppelDraft("p", "half a thought");
    setDoppelDraft("q", "another");
    expect(doppelDraft("p")).toBe("half a thought");
    setDoppelDraft("p", "");
    expect(doppelDraft("p")).toBe("");
    expect(doppelDraft("q")).toBe("another");
    setDoppelDraft("q", "");
  });

  it("explains why something did not start in plain words", () => {
    expect(doppelSkipLabel("daily_cap")).toContain("budget");
    expect(doppelSkipLabel("no_harness")).toContain("Claude Code");
    expect(doppelSkipLabel("already_running")).toContain("try again");
    expect(doppelSkipLabel("plan_nearly_used")).toContain("holding back");
  });
});

describe("tempo", () => {
  it("is explained in plain words", () => {
    expect(doppelTempoLabel("active")).toContain("keeps up with you");
    expect(doppelTempoLabel("production")).toContain("operating");
    expect(doppelTempoLabel("quiet")).toContain("cannot wait");
  });

  it("puts dependency research in the plan stage", () => {
    expect(doppelStage(item({ watch: "dependencies", kind: "next" }))).toBe("plan");
    expect(doppelStage(item({ watch: "dependencies", kind: "risk" }))).toBe("plan");
  });
});

describe("doppelFooter", () => {
  it("explains itself before any run", () => {
    expect(doppelFooter(view({ harness: null }), NOW)).toBe("no harness installed");
    expect(doppelFooter(view(), NOW)).toBe(
      "first check after your next finished turn · claude-haiku-5-5",
    );
  });

  it("shows the last check and the model", () => {
    const v = view({
      lastRun: {
        atMs: NOW - 4 * 60_000,
        strong: false,
        model: "claude-haiku-5-5",
        durationMs: 4000,
        outcome: "nothing",
        added: 0,
        resolved: 0,
      },
    });
    expect(doppelFooter(v, NOW)).toBe("checked 4m ago · claude-haiku-5-5");
  });

  it("surfaces a failed check", () => {
    const v = view({
      model: "",
      lastRun: {
        atMs: NOW - 2 * 3_600_000,
        strong: false,
        model: "",
        durationMs: 1,
        outcome: "failed",
        added: 0,
        resolved: 0,
        error: "claude not found",
      },
    });
    expect(doppelFooter(v, NOW)).toBe("last check failed 2h ago");
  });
});

describe("labels", () => {
  it("formats ages compactly", () => {
    expect(doppelAge(NOW - 30_000, NOW)).toBe("now");
    expect(doppelAge(NOW - 5 * 60_000, NOW)).toBe("5m");
    expect(doppelAge(NOW - 3 * 86_400_000, NOW)).toBe("3d");
  });

  it("says where a fix's pull request is at", () => {
    const pr = { number: 7, url: "u", state: "open" as const };
    expect(doppelPrStatus({ ...pr, checks: "green" })).toBe("checks passing");
    expect(doppelPrStatus({ ...pr, checks: "red" })).toBe("checks failing");
    expect(doppelPrStatus({ ...pr, checks: "pending" })).toBe("checks running");
    expect(doppelPrStatus({ ...pr, checks: "none" })).toBe("no checks");
    expect(doppelPrStatus({ ...pr, state: "merged", checks: "red" })).toBe("merged");
    expect(doppelPrStatus({ ...pr, state: "closed", checks: "none" })).toBe(
      "closed without merging",
    );
    expect(
      doppelClosedLabel(
        item({ status: "done", note: "x", pr: { ...pr, state: "merged", checks: "green" } }),
      ),
    ).toBe("Handled · PR #7 merged");
  });

  it("explains how a closed item was closed", () => {
    expect(doppelClosedLabel(item({ status: "done", note: "merged in abc123" }))).toBe(
      "done — merged in abc123",
    );
    expect(doppelClosedLabel(item({ status: "dismissed", dismissReason: "wrong" }))).toBe(
      "dismissed as wrong",
    );
    expect(doppelClosedLabel(item({ status: "snoozed" }))).toBe("snoozed");
    expect(doppelClosedLabel(item({ status: "ignored" }))).toBe(
      "left alone for a week — taken as not interested",
    );
  });
});

describe("one recommended action per card", () => {
  it("recommends by what is known, and keeps the rest available", () => {
    const v = view();
    expect(doppelActions(item(), v)).toEqual({ primary: "start", others: ["investigate", "fix"] });
    expect(doppelActions(item({ kind: "risk" }), v)).toEqual({
      primary: "investigate",
      others: ["start", "fix"],
    });
    expect(doppelActions(item({ research: "Reachable." }), v)).toEqual({
      primary: "fix",
      others: ["start", "investigate"],
    });
  });

  it("leads with what a look asked for, unless that is switched off", () => {
    const v = view();
    expect(doppelActions(item({ kind: "next", recommended: "fix" }), v)).toEqual({
      primary: "fix",
      others: ["start", "investigate"],
    });
    expect(doppelActions(item({ research: "Done.", recommended: "research" }), v).primary).toBe(
      "investigate",
    );
    expect(doppelRecommendation(item({ recommended: "research" }), v)).toBe(
      "Doppel recommends investigating this",
    );
    expect(doppelRecommendation(item({ recommended: "fix" }), v)).toBe(
      "Doppel recommends fixing this",
    );
    expect(doppelRecommendation(item(), v)).toBeNull();
    const off = view({ settings: { ...v.settings, research: "off" } });
    expect(doppelActions(item({ kind: "risk", recommended: "research" }), off).primary).toBe(
      "start",
    );
    expect(doppelRecommendation(item({ recommended: "research" }), off)).toBeNull();
  });

  it("never offers what is switched off or has nothing to run on", () => {
    const off = view({ settings: { ...view().settings, research: "off", fix: "off" } });
    expect(doppelActions(item({ research: "Reachable.", kind: "risk" }), off)).toEqual({
      primary: "start",
      others: [],
    });
    expect(doppelActions(item({ kind: "risk" }), view({ harness: null }))).toEqual({
      primary: "investigate",
      others: ["fix"],
    });
    expect(
      doppelActions(item(), view({ harness: null, strongHarness: null, settings: off.settings })),
    ).toEqual({ primary: null, others: [] });
  });
});

describe("what arrives", () => {
  it("toasts risks and what sits in review, ship and operate; the rest only lights the dot", () => {
    expect(doppelToastworthy(item({ kind: "risk" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "pull_requests" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "ci" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "issues" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "ideas" }))).toBe(false);
    expect(doppelToastworthy(item({ kind: "next" }))).toBe(false);
    expect(doppelToastworthy(item({ watch: "dependencies", kind: "next" }))).toBe(false);
    expect(doppelToastworthy(item())).toBe(false);
  });

  it("finds new cards and Doppel's answers since the last look, not restored ones", () => {
    const before = doppelMark(
      view({
        closed: [item({ id: "old111", status: "dismissed", kind: "risk" })],
        thread: [{ seq: 1, atMs: 1, role: "user", text: "why?" }],
      }),
    );
    const after = view({
      items: [
        item({ id: "old111", kind: "risk" }), // restored: not news
        item({ id: "new111", kind: "risk", title: "CVE" }),
        item({ id: "new222", kind: "next", title: "A plan" }), // dot only
      ],
      thread: [
        { seq: 1, atMs: 1, role: "user", text: "why?" },
        { seq: 2, atMs: 2, role: "event", text: "New: CVE", itemId: "new111" },
        { seq: 3, atMs: 3, role: "doppel", text: "Because." }, // a reply
        { seq: 4, atMs: 4, role: "doppel", text: "Studied the project." }, // not a reply
        { seq: 5, atMs: 5, role: "doppel", text: "Investigation finished.", itemId: "new111" },
      ],
    });
    const found = doppelArrivals(before, after);
    expect(found.items.map((i) => i.id)).toEqual(["new111"]);
    expect(found.messages.map((m) => m.seq)).toEqual([3, 5]);
  });

  it("puts the most pressing card on the toast, else Doppel's latest answer", () => {
    const a = view({ projectSlug: "a" });
    const b = view({ projectSlug: "b" });
    const review = item({ id: "r", watch: "pull_requests", createdAtMs: 3 });
    const risk = item({ id: "k", kind: "risk", watch: "ci", createdAtMs: 1 });
    const deploy = item({ id: "d", kind: "risk", watch: "deployments", createdAtMs: 2 });
    expect(
      doppelToastPick(
        [
          { view: a, items: [review, risk], messages: [] },
          { view: b, items: [deploy], messages: [] },
        ],
        "a",
      ),
    ).toEqual({ kind: "item", slug: "b", item: deploy, more: 2 });
    const reply = { seq: 9, atMs: 9, role: "doppel" as const, text: "Done.", itemId: "k" };
    expect(
      doppelToastPick([{ view: view({ items: [risk] }), items: [], messages: [reply] }], "p"),
    ).toEqual({ kind: "message", slug: "p", message: reply, about: risk.title });
    expect(doppelToastPick([], "p")).toBeNull();
  });

  it("runs a card's recommended action from outside the inbox", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_research") throw "daily_cap";
      return null;
    });
    const args = { slug: "p", rootPath: "/repo", view: view(), item: item() };
    expect(await performDoppelAction("investigate", args)).toContain("budget");
    const s = spawns();
    expect(await performDoppelAction("start", args)).toBeNull();
    s.stop();
    expect(s.detail[0]).toMatchObject({ projectSlug: "p", worktreeId: "/repo" });
  });
});

describe("sessions Doppel started", () => {
  it("are found by their session id, open or closed, only when Doppel dispatched them", () => {
    __setDoppelViewForTests(
      view({
        items: [
          item({ id: "aaaaaa", claimedBy: "raum-codex-1", dispatched: true, status: "claimed" }),
          item({ id: "bbbbbb", claimedBy: "raum-claude-2", status: "claimed" }),
        ],
        closed: [
          item({ id: "cccccc", claimedBy: "raum-codex-3", dispatched: true, status: "done" }),
        ],
      }),
    );
    expect(doppelItemForSession("raum-codex-1")?.item.id).toBe("aaaaaa");
    expect(doppelItemForSession("raum-codex-3")).toMatchObject({ slug: "p" });
    // Claimed by a session the user started on their own: not Doppel's.
    expect(doppelItemForSession("raum-claude-2")).toBeUndefined();
    expect(doppelItemForSession(undefined)).toBeUndefined();
  });
});

describe("markDoppelSeen", () => {
  it("says which cards were on screen", async () => {
    await markDoppelSeen("p", ["ab12cd"]);
    expect(invoke).toHaveBeenCalledWith("doppel_mark_seen", {
      projectSlug: "p",
      itemIds: ["ab12cd"],
    });
  });
});

describe("doppelReceipt", () => {
  it("names what was checked and when, and what could not be seen, by reason", () => {
    expect(doppelReceipt([view()], NOW)).toEqual({
      line: "Nothing yet — first check after the next heartbeat",
      blind: null,
    });
    expect(doppelReceipt([view({ checkedAtMs: { ci: NOW - 30_000 } })], NOW)).toEqual({
      line: "All clear · checked CI just now",
      blind: null,
    });
    // Across projects: the union of what answered, the newest time.
    expect(
      doppelReceipt(
        [
          view({ checkedAtMs: { issues: NOW - 7_200_000, ci: NOW - 600_000 } }),
          view({
            checkedAtMs: { pull_requests: NOW - 3_600_000, operations: 0 },
            blind: { audit: "cargo audit is not installed" },
          }),
        ],
        NOW,
      ),
    ).toEqual({
      line: "All clear · checked pull requests, CI and issues 10m ago",
      blind: "Could not see: audits (cargo audit is not installed)",
    });
  });
});
