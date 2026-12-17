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
  doppelSnapshot,
  doppelToastPick,
  doppelToastworthy,
  markDoppelSeen,
  performDoppelAction,
  doppelAge,
  doppelClosedLabel,
  doppelDraft,
  doppelEvidenceUrl,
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
  doppelUsage,
  doppelMeter,
  doppelUsageMeter,
  fixDoppelItem,
  loadDoppelFixPrompt,
  runDoppelNow,
  sendToDoppel,
  startDoppelItem,
  DOPPEL_AWAY_MS,
  type DoppelBriefing,
  closeDoppelInbox,
  doppelActionNote,
  doppelActionTitle,
  doppelBriefingDue,
  doppelBriefingLines,
  doppelBriefingQuiet,
  doppelBriefingReaction,
  doppelBriefingSince,
  doppelBriefingSummary,
  doppelBriefingWins,
  doppelInbox,
  doppelIntroRead,
  doppelMood,
  doppelNeedsFirstLook,
  doppelTopCard,
  fetchDoppelBriefing,
  markDoppelFirstLookStarted,
  markDoppelIntroRead,
  openDoppelInbox,
  setDoppelPresence,
  type DoppelSource,
  type DoppelPlanShare,
  doppelBannerProject,
  doppelConsentRequests,
  setDoppelSourceConsent,
  type DoppelActivity,
  doppelActivities,
  doppelActivity,
  doppelActivityMood,
  doppelElapsed,
  type DoppelFact,
  doppelFactGroups,
  doppelGettingToKnow,
  doppelHydrationLine,
  doppelView,
  refreshDoppel,
  type DoppelProjectConfig,
  type DoppelSettings,
  type DoppelProbe,
  doppelClock,
  doppelDay,
  doppelEntrySide,
  doppelJobState,
  doppelJobStateLabel,
  doppelTimeline,
  DOPPEL_CAPABILITY_LABEL,
  setDoppelPermission,
  type DoppelSelection,
  doppelProjectPicture,
  doppelSelectionLine,
  doppelSituationAnswer,
  doppelSituationForget,
  doppelWorkStateLabel,
  type DoppelEffect,
  type DoppelMessage,
  confirmDoppelEffect,
  doppelDestination,
  doppelMessageActions,
  doppelPublishQuestion,
  answerDoppelPublish,
  loadDoppelThreadPage,
  retryDoppelMessage,
  undoDoppelEffect,
  type DoppelDuty,
  DOPPEL_BUDGET_WAIT,
  doppelDutyLine,
  doppelDutySettle,
  doppelOwedGroups,
  doppelWeekLine,
  doppelWeekTotalLine,
  fetchDoppelWeek,
} from "./doppel";
import {
  NOW,
  doppelActivityFixture as activity,
  doppelHydrationFixture as hydration,
  doppelItem as item,
  doppelViewFixture as view,
  doppelWeekFixture as week,
} from "./doppel.testkit";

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
  it("starts with the claim marker the backend binds the session with", () => {
    const prompt = doppelLaunchPrompt(item());
    // First, so the 4 KB raum keeps of a long prompt still holds it.
    expect(prompt.startsWith("(doppel:ab12cd)\n\nAdd a test for retry backoff")).toBe(true);
    expect(prompt).toContain("Context: The agent said it did not run the e2e suite.");
    expect(prompt.match(/doppel:ab12cd/g)).toHaveLength(1);
  });

  it("falls back to the title when there is no prompt", () => {
    expect(doppelLaunchPrompt(item({ prompt: "  ", why: "" }))).toBe(
      "(doppel:ab12cd)\n\nCover the retry path with a test",
    );
  });
});

const effect = (over: Partial<DoppelEffect> = {}): DoppelEffect => ({
  id: 1,
  messageSeq: 10,
  ord: 0,
  kind: "task",
  state: "applied",
  receiptSeq: 11,
  itemId: null,
  line: "Added a card: Cover the retry path",
  choices: [],
  undoLabel: "Undo: remove the card",
  outcome: null,
  ...over,
});

const PROJECTS = [
  { slug: "shop", name: "Shop" },
  { slug: "api", name: "Acme API" },
];

describe("doppelDestination", () => {
  it("doppelDestination: a reply's project wins over a mention", () => {
    expect(
      doppelDestination({
        text: "@api not this one",
        reply: { slug: "shop" },
        active: "api",
        projects: PROJECTS,
      }),
    ).toEqual({ slug: "shop", scope: "project" });
  });

  it("doppelDestination: only a leading @ names a project; a pasted one does not", () => {
    const to = (text: string) => doppelDestination({ text, active: "shop", projects: PROJECTS });
    expect(to("@api is CI red?")).toEqual({ slug: "api", scope: "project" });
    expect(to("  @acme-api is CI red?")).toEqual({ slug: "api", scope: "project" });
    expect(to("@api")).toEqual({ slug: "api", scope: "project" });
    // Later in the text, pasted or typed: the active project.
    expect(to("the log says @api failed")).toEqual({ slug: "shop", scope: "project" });
    expect(to("see @all of it")).toEqual({ slug: "shop", scope: "project" });
    // Not a whole name, or no project of that name.
    expect(to("@apis are slow")).toEqual({ slug: "shop", scope: "project" });
    expect(to("@api.v2 is down")).toEqual({ slug: "shop", scope: "project" });
  });

  it("doppelDestination: @all sends to all projects", () => {
    expect(
      doppelDestination({ text: "@all stop flagging lint", active: "shop", projects: PROJECTS }),
    ).toEqual({ slug: "shop", scope: "all" });
    expect(
      doppelDestination({ text: "@ALL\nno CI please", active: "api", projects: PROJECTS }),
    ).toEqual({ slug: "api", scope: "all" });
    // A reply goes to its project even then.
    expect(
      doppelDestination({
        text: "@all yes",
        reply: { slug: "api" },
        active: "shop",
        projects: PROJECTS,
      }),
    ).toEqual({ slug: "api", scope: "project" });
  });
});

describe("doppelMessageActions", () => {
  const msg = (over: Partial<DoppelMessage>): DoppelMessage => ({
    seq: 11,
    atMs: NOW,
    role: "doppel",
    text: "Added a card: Cover the retry path",
    ...over,
  });
  it("the weekly message offers only Reply: a lesson is corrected by answering", () => {
    const weekly = msg({ text: "What I picked up this week:" });
    expect(doppelMessageActions(weekly, [], { project: "shop" }).map((a) => a.id)).toEqual([
      "reply",
    ]);
  });
  it("doppelMessageActions: reply on doppel rows, one undo per undoable effect, send again on failed messages", () => {
    const ids = (m: DoppelMessage, effects: DoppelEffect[] = []) =>
      doppelMessageActions(m, effects, { project: "shop" }).map((a) => [a.id, a.label]);
    // A receipt reporting two changes: one Undo each, while each can be
    // undone; not for another row's effect, a waiting one or one undone.
    const effects = [
      effect({ id: 1, undoLabel: "Undo: remove the card" }),
      effect({ id: 2, ord: 1, kind: "instruction", undoLabel: "Undo: forget this instruction" }),
      effect({ id: 3, receiptSeq: 12, undoLabel: "Undo: elsewhere" }),
      effect({
        id: 4,
        state: "awaiting",
        undoLabel: null,
        choices: [{ choice: "accept", label: "Stop watching" }],
      }),
      effect({ id: 5, state: "undone", undoLabel: "Undo: again" }),
      effect({ id: 6, undoLabel: null }),
    ];
    expect(ids(msg({}), effects)).toEqual([
      ["reply", "Reply"],
      ["undo", "Undo: remove the card"],
      ["undo", "Undo: forget this instruction"],
    ]);
    expect(doppelMessageActions(msg({}), effects, { project: "shop" })[1]!.effect?.id).toBe(1);
    // An event about a card can be answered; one about nothing cannot.
    expect(ids(msg({ role: "event", itemId: "ab12cd" }))).toEqual([["reply", "Reply"]]);
    expect(ids(msg({ role: "event" }))).toEqual([]);
    // The user's own message: Send again only when doppel could not read it.
    expect(ids(msg({ role: "user", ingest: "failed" }))).toEqual([["send_again", "Send again"]]);
    for (const ingest of ["pending", "answering", "done", undefined] as const) {
      expect(ids(msg({ role: "user", ingest }))).toEqual([]);
    }
  });
});

describe("chat commands", () => {
  it("confirm, undo, page and send again call the backend and say why not", async () => {
    invoke.mockResolvedValueOnce(effect({ state: "applied", outcome: "Saved." }));
    expect(await confirmDoppelEffect("p", 4, "accept_all")).toEqual({
      effect: effect({ state: "applied", outcome: "Saved." }),
    });
    expect(invoke).toHaveBeenLastCalledWith("doppel_effect_confirm", {
      projectSlug: "p",
      effectId: 4,
      choice: "accept_all",
    });
    invoke.mockRejectedValueOnce("That question was answered already.");
    expect(await confirmDoppelEffect("p", 4, "decline")).toEqual({
      error: "That question was answered already.",
    });

    invoke.mockResolvedValueOnce(effect({ state: "undone", undoLabel: null }));
    expect(await undoDoppelEffect("p", 1)).toEqual({
      effect: effect({ state: "undone", undoLabel: null }),
    });
    expect(invoke).toHaveBeenLastCalledWith("doppel_effect_undo", {
      projectSlug: "p",
      effectId: 1,
    });
    invoke.mockRejectedValueOnce("It changed since; nothing was undone.");
    expect(await undoDoppelEffect("p", 1)).toEqual({
      error: "It changed since; nothing was undone.",
    });

    const page = { messages: [], effects: [], atStart: true };
    invoke.mockResolvedValueOnce(page);
    expect(await loadDoppelThreadPage("p", 30)).toEqual(page);
    expect(invoke).toHaveBeenLastCalledWith("doppel_thread_page", {
      projectSlug: "p",
      beforeSeq: 30,
      limit: 40,
    });

    expect(await retryDoppelMessage("p", 9)).toBeNull();
    expect(invoke).toHaveBeenLastCalledWith("doppel_message_retry", { projectSlug: "p", seq: 9 });
    invoke.mockRejectedValueOnce("Only a message doppel could not read can be sent again.");
    expect(await retryDoppelMessage("p", 9)).toBe(
      "Only a message doppel could not read can be sent again.",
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
      // Recorded as doppel's launch prompt, not the developer's typing.
      promptAuthor: "doppel",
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

describe("refreshDoppel", () => {
  it("never lets an older answer overwrite a newer one", async () => {
    // Two reads in flight; the backend answers the second first.
    const answers: ((v: unknown) => void)[] = [];
    invoke.mockImplementation(
      (cmd: unknown) =>
        new Promise((resolve) => {
          if (cmd === "doppel_get") answers.push(resolve);
          else resolve(null);
        }),
    );
    const first = refreshDoppel("p");
    const second = refreshDoppel("p");
    answers[1]!(view({ running: false, unseen: 2 }));
    await second;
    answers[0]!(view({ running: true, unseen: 0 }));
    await first;
    expect(doppelView("p")?.running).toBe(false);
    expect(doppelView("p")?.unseen).toBe(2);

    // A later read still lands.
    invoke.mockImplementation(async () => view({ unseen: 5 }));
    await refreshDoppel("p");
    expect(doppelView("p")?.unseen).toBe(5);
  });
});

describe("fixDoppelItem", () => {
  it("asks the backend to dispatch the fix, and nothing else", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix") {
        return { sessionId: "raum-codex-1-2", worktreePath: "/wt", branch: "doppel/x-1a2b" };
      }
      if (cmd === "worktree_list") return [];
      return null;
    });
    const s = spawns();
    expect(await fixDoppelItem("p", "ab12cd")).toBeNull();
    s.stop();
    expect(invoke).toHaveBeenCalledWith("doppel_fix", { projectSlug: "p", id: "ab12cd" });
    // The backend creates the worktree, starts the session and claims the
    // card; the frontend no longer does any of it, and no pane is asked for.
    const cmds = invoke.mock.calls.map((c) => c[0]);
    for (const gone of [
      "doppel_fix_plan",
      "worktree_create",
      "terminal_spawn_background",
      "doppel_item_started",
      "doppel_dispatch_failed",
    ]) {
      expect(cmds, gone).not.toContain(gone);
    }
    expect(s.detail).toHaveLength(0);
    // The claim is fetched right away, so the dock shows the session with
    // doppel's mark; the worktree lists follow the backend's own event.
    expect(invoke).toHaveBeenCalledWith("doppel_get", { projectSlug: "p" });
  });

  it("says what went wrong, whatever shape the error has", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix") throw "binary `codex` not found on PATH";
      return null;
    });
    expect(await fixDoppelItem("p", "ab12cd")).toBe("binary `codex` not found on PATH");
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix") throw new Error("branch already exists");
      return null;
    });
    expect(await fixDoppelItem("p", "ab12cd")).toBe("branch already exists");
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix") throw { code: 1 };
      return null;
    });
    expect(await fixDoppelItem("p", "ab12cd")).toBe("could not start the fix");
  });

  it("is what a card's fix action runs, from any surface", async () => {
    const args = { slug: "p", rootPath: "/repo", view: view(), item: item() };
    expect(await performDoppelAction("fix", args)).toBeNull();
    expect(invoke).toHaveBeenCalledWith("doppel_fix", { projectSlug: "p", id: "ab12cd" });
  });
});

describe("loadDoppelFixPrompt", () => {
  it("loads the exact prompt from the backend, or says why it could not", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_fix_prompt" ? "Fix it.\n\nOpen a pull request.\n(doppel:ab12cd)" : null,
    );
    expect(await loadDoppelFixPrompt("p", "ab12cd")).toEqual({
      text: "Fix it.\n\nOpen a pull request.\n(doppel:ab12cd)",
    });
    expect(invoke).toHaveBeenCalledWith("doppel_fix_prompt", { projectSlug: "p", id: "ab12cd" });
    invoke.mockImplementation(async () => {
      throw "item is not open";
    });
    expect(await loadDoppelFixPrompt("p", "ab12cd")).toEqual({ error: "item is not open" });
  });
});

describe("backend skips", () => {
  it("come back as values instead of throwing", async () => {
    invoke.mockRejectedValueOnce("already_running");
    expect(await runDoppelNow("p")).toBe("already_running");
    expect(await runDoppelNow("p")).toBeNull();
    invoke.mockRejectedValueOnce("daily_cap");
    expect(await sendToDoppel({ slug: "p", scope: "project", text: "hi" })).toEqual({
      skip: "daily_cap",
    });
    expect(invoke).toHaveBeenLastCalledWith("doppel_send", {
      projectSlug: "p",
      text: "hi",
      scope: "project",
      replyTo: null,
    });
    invoke.mockRejectedValueOnce("not_saved");
    expect(
      await sendToDoppel({ slug: "p", scope: "project", text: "yes", replyTo: { seq: 7 } }),
    ).toEqual({ skip: "not_saved" });
    expect(invoke).toHaveBeenLastCalledWith("doppel_send", {
      projectSlug: "p",
      text: "yes",
      scope: "project",
      replyTo: { seq: 7 },
    });
    // Stored: its seq, at once.
    invoke.mockResolvedValueOnce({ seq: 12 });
    expect(
      await sendToDoppel({
        slug: "p",
        scope: "all",
        text: "@all stop",
        replyTo: { itemId: "ab12cd" },
      }),
    ).toEqual({ seq: 12 });
    expect(invoke).toHaveBeenLastCalledWith("doppel_send", {
      projectSlug: "p",
      text: "@all stop",
      scope: "all",
      replyTo: { itemId: "ab12cd" },
    });
    expect(doppelSkipLabel("not_saved")).toBe(
      "your message could not be saved, so nothing was sent",
    );
  });
});

describe("configureDoppel", () => {
  it("sends only the edited global preference", async () => {
    await configureDoppel({ auto_merge_dependabot: "patch" });
    expect(invoke).toHaveBeenCalledWith("doppel_configure", {
      patch: { auto_merge_dependabot: "patch" },
    });
  });
});

describe("presence and status", () => {
  it("maps the view onto the face, and something new always wins", () => {
    expect(doppelPresence(undefined)).toBe("off");
    expect(doppelPresence(view({ enabled: false }))).toBe("off");
    expect(doppelPresence(view())).toBe("idle");
    expect(doppelPresence(view({ paused: true }))).toBe("paused");
    expect(doppelPresence(view({ running: true }))).toBe("thinking");
    expect(doppelPresence(view({ researching: ["ab12cd"] }))).toBe("thinking");
    // doppel being busy must not hide that it has something for you.
    expect(doppelPresence(view({ unseen: 2, running: true }))).toBe("attention");
  });

  it("says in a few words what is going on", () => {
    expect(doppelStatusLine(view({ enabled: false }))).toBe("off");
    expect(doppelStatusLine(view())).toBe("all quiet");
    expect(doppelStatusLine(view({ items: [item()] }))).toBe("1 open");
    expect(doppelStatusLine(view({ unseen: 3 }))).toBe("3 new");
    expect(doppelStatusLine(view({ running: true }))).toBe("checking…");
    // An older backend's `researching`: a card's id, or "" for ideas.
    expect(doppelStatusLine(view({ researching: ["ab12cd"] }))).toBe("investigating…");
    expect(doppelStatusLine(view({ researching: [""] }))).toBe("looking for ideas…");
    expect(doppelStatusLine(view({ unseen: 2, running: true }))).toBe("2 new · checking…");
  });

  it("names what it is doing, with how far along it is", () => {
    const busy = (...activity: DoppelActivity[]) => doppelStatusLine(view({ activity }));
    expect(busy(activity("studying", { detail: "reading 31 chats" }))).toBe(
      "studying the project — reading 31 chats…",
    );
    expect(busy(activity("scouting", { detail: "tokio" }))).toBe("researching tokio…");
    expect(busy(activity("starting_fix", { itemId: "ab12cd" }))).toBe("starting a fix…");
    expect(busy(activity("reflecting"))).toBe("thinking over what it learned…");
    expect(busy(activity("probing"))).toBe("running health checks…");
    expect(busy(activity("probing", { detail: "fly status" }))).toBe("running fly status…");
    expect(busy(activity("merging", { detail: "#123" }))).toBe("merging dependency update #123…");
    // The most telling one is said when several run at once.
    expect(busy(activity("watching"), activity("answering"), activity("scouting"))).toBe(
      "answering…",
    );
    // The activity list wins over the older flags once the backend sends it.
    expect(doppelStatusLine(view({ running: true, activity: [activity("studying")] }))).toBe(
      "studying the project…",
    );
  });
});

describe("what doppel is doing", () => {
  it("picks one activity by importance, the longest-running among equals", () => {
    const pick = (...list: DoppelActivity[]) => doppelActivity(view({ activity: list }))?.kind;
    expect(pick()).toBeUndefined();
    expect(pick(activity("watching"), activity("starting_fix"), activity("studying"))).toBe(
      "starting_fix",
    );
    expect(pick(activity("looking"), activity("studying"), activity("ideas"))).toBe("studying");
    expect(pick(activity("answering"), activity("ideas"))).toBe("ideas");
    expect(pick(activity("scouting"), activity("looking"))).toBe("looking");
    expect(pick(activity("merging"), activity("reflecting"))).toBe("reflecting");
    const older = activity("researching", { itemId: "old", startedAtMs: NOW - 5000 });
    const newer = activity("ideas", { startedAtMs: NOW });
    expect(doppelActivity(view({ activity: [newer, older] }))).toBe(older);
  });

  it("falls back to the older flags while the backend sends no activity", () => {
    expect(doppelActivity(view())).toBeNull();
    expect(doppelActivity(view({ activity: undefined, running: true }))?.kind).toBe("looking");
    expect(doppelActivities(view({ researching: ["ab12cd", ""] }))).toEqual([
      { kind: "researching", itemId: "ab12cd", auto: false, startedAtMs: 0 },
      { kind: "ideas", auto: false, startedAtMs: 0 },
    ]);
    // Any work counts as busy for the face, not only a look.
    expect(doppelPresence(view({ activity: [activity("watching")] }))).toBe("thinking");
  });

  it("says how long something has been running", () => {
    expect(doppelElapsed(NOW - 12_400, NOW)).toBe("12s");
    expect(doppelElapsed(NOW - 3 * 60_000, NOW)).toBe("3m");
    expect(doppelElapsed(NOW - 2 * 3600_000, NOW)).toBe("2h");
    expect(doppelElapsed(NOW + 500, NOW)).toBe("0s");
  });

  it("wears what it is doing: glasses, a magnifier, a scan, looking around", () => {
    expect(doppelActivityMood("studying")).toBe("reading");
    for (const kind of ["researching", "ideas", "scouting"] as const) {
      expect(doppelActivityMood(kind), kind).toBe("searching");
    }
    for (const kind of ["watching", "probing", "merging"] as const) {
      expect(doppelActivityMood(kind), kind).toBe("watching");
    }
    for (const kind of ["looking", "answering", "reflecting", "starting_fix"] as const) {
      expect(doppelActivityMood(kind), kind).toBe("thinking");
    }
  });

  it("lets something new win in the top row, the activity where you asked", () => {
    const studying = activity("studying");
    expect(doppelMood("thinking", studying)).toBe("reading");
    expect(doppelMood("attention", studying)).toBe("attention");
    expect(doppelMood("attention", studying, { activityFirst: true })).toBe("reading");
    expect(doppelMood("attention", null, { activityFirst: true })).toBe("attention");
    // Off is off, whatever was still running.
    expect(doppelMood("off", studying, { activityFirst: true })).toBe("asleep");
  });

  it("carries the most important activity across projects into the overview", () => {
    const here = view({ projectSlug: "a", activity: [activity("looking")] });
    const there = view({ projectSlug: "b", activity: [activity("studying")] });
    const off = view({ projectSlug: "c", enabled: false, activity: [activity("starting_fix")] });
    const overview = doppelOverview([here, there, off], "a");
    expect(overview.activity).toMatchObject({ kind: "studying", projectSlug: "b" });
    expect(overview.presence).toBe("thinking");
    expect(overview.line).toBe("checking…");
    // Among equals the active project's comes first.
    const alsoHere = view({ projectSlug: "a", activity: [activity("studying")] });
    expect(doppelOverview([there, alsoHere], "a").activity?.projectSlug).toBe("a");
  });
});

describe("one doppel for every project", () => {
  it("lets the face speak for projects that are not on screen", () => {
    const here = view({ projectSlug: "a" });
    const busy = view({ projectSlug: "b", running: true });
    const news = view({ projectSlug: "c", unseen: 2 });
    expect(doppelOverview([here], "a")).toEqual({
      presence: "idle",
      line: "all quiet",
      unseen: 0,
      activity: null,
    });
    expect(doppelOverview([here, news], "a")).toEqual({
      presence: "attention",
      line: "all quiet · 2 new in other projects",
      unseen: 2,
      activity: null,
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
    // The check question waiting for an answer needs the user as well.
    const asks = view({
      projectSlug: "a",
      items: [item()],
      checkQuestion: {
        id: "q1",
        askedMs: 1,
        first: true,
        items: [
          { key: "p1", kind: "status", label: "x", command: "fly status", leftOut: false },
          { key: "p2", kind: "status", label: "y", command: "fly status -a b", leftOut: false },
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

  it("says in the line when it is holding back because today's budget is spent", () => {
    const spent = view({
      projectSlug: "a",
      budgetSpent: true,
      backingOff: true,
      planUsedPercent: 91,
    });
    // The budget wins over the plan: it is what stops doppel.
    expect(doppelOverview([spent], "a").line).toBe(
      "all quiet · holding back (today's budget is spent)",
    );
    // The budget is shared by every project: spent in one, said for all.
    expect(
      doppelOverview([view({ projectSlug: "a" }), { ...spent, projectSlug: "b" }], "a").line,
    ).toBe("all quiet · holding back (today's budget is spent)");
    // Holding back wins over what it cannot see.
    expect(
      doppelOverview(
        [view({ projectSlug: "a", blind: { ci: "rate-limited" }, budgetSpent: true })],
        "a",
      ).line,
    ).toBe("all quiet · holding back (today's budget is spent)");
    // A project doppel is off for says nothing.
    expect(
      doppelOverview(
        [view({ projectSlug: "a" }), view({ projectSlug: "b", enabled: false, budgetSpent: true })],
        "a",
      ).line,
    ).toBe("all quiet");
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

const share = (over: Partial<DoppelPlanShare> = {}): DoppelPlanShare => ({
  label: "5h",
  usedPercent: 62,
  doppelPercent: 3,
  doppelUsd: 1.2,
  resetsAtMs: null,
  ...over,
});

describe("doppelUsage", () => {
  it("says the day's spend against a dollar budget", () => {
    // With a budget, the spend across every project replaces this one's cost.
    expect(
      doppelUsage(view({ dailyBudgetCents: 500, spentTodayUsd: 1.234, costTodayUsd: 0.4 })),
    ).toBe("$1.23 of $5.00 today");
    expect(doppelUsage(view({ dailyBudgetCents: 250, spentTodayUsd: 0.004 }))).toBe(
      "$<0.01 of $2.50 today",
    );
    expect(doppelUsage(view({ dailyBudgetCents: 250 }))).toBe("$0.00 of $2.50 today");
    // A dollar budget is what the user set, even on a plan.
    expect(doppelUsage(view({ dailyBudgetCents: 500, spentTodayUsd: 1, planShare: share() }))).toBe(
      "$1.00 of $5.00 today",
    );
  });

  it("says doppel's part of the plan window on a subscription", () => {
    expect(doppelUsage(view({ spentTodayUsd: 1.2, planShare: share() }))).toBe(
      "3% of your 5h plan",
    );
    expect(doppelUsage(view({ planShare: share({ label: "7d", doppelPercent: 12.4 }) }))).toBe(
      "12% of your 7d plan",
    );
    expect(doppelUsage(view({ planShare: share({ doppelPercent: 0.43 }) }))).toBe(
      "0.4% of your 5h plan",
    );
    expect(doppelUsage(view({ planShare: share({ doppelPercent: 0.02 }) }))).toBe(
      "<0.1% of your 5h plan",
    );
    expect(doppelUsage(view({ planShare: share({ doppelPercent: 0 }) }))).toBe(
      "0% of your 5h plan",
    );
    // Its part not known yet: how full the window is.
    expect(doppelUsage(view({ planShare: share({ doppelPercent: null }) }))).toBe(
      "5h plan 62% used",
    );
  });

  it("says dollars where a harness prices its runs, and tokens only when nothing else is known", () => {
    expect(doppelUsage(view())).toBe("no usage yet today");
    expect(doppelUsage(view({ tokensToday: 84_000, costTodayUsd: 0.412 }))).toBe("$0.41 today");
    expect(doppelUsage(view({ spentTodayUsd: 0.17, costTodayUsd: 0.05 }))).toBe("$0.17 today");
    expect(doppelUsage(view({ planUsedPercent: 37 }))).toBe("plan 37% used");
    expect(doppelUsage(view({ tokensToday: 950 }))).toBe("950 tokens today");
    expect(
      doppelUsage(
        view({
          tokensToday: 84_000,
          strongTokensToday: 1_260_000,
          dispatchedTokensToday: 2_400_000,
        }),
      ),
    ).toBe("3.7M tokens today");
  });
});

describe("doppelUsageMeter", () => {
  it("fills with the day's spend against a dollar budget", () => {
    expect(doppelUsageMeter(view({ dailyBudgetCents: 500, spentTodayUsd: 1.25 }))).toEqual({
      percent: 25,
      window: null,
      ceiling: null,
      level: "ok",
    });
    // Never wider than the bar.
    expect(
      doppelUsageMeter(view({ dailyBudgetCents: 500, spentTodayUsd: 7, budgetSpent: true })),
    ).toMatchObject({ percent: 100, level: "over" });
  });

  it("is the plan window on a subscription: everyone's use, doppel's part, its ceiling", () => {
    expect(doppelUsageMeter(view({ planShare: share({ doppelPercent: 0.4 }) }))).toEqual({
      percent: 0.4,
      window: 62,
      ceiling: 85,
      level: "ok",
    });
    expect(
      doppelUsageMeter(view({ planCeilingPercent: 0, planShare: share({ doppelPercent: null }) })),
    ).toEqual({ percent: 0, window: 62, ceiling: null, level: "ok" });
    expect(doppelUsageMeter(view({ planUsedPercent: 91, backingOff: true }))).toEqual({
      percent: 0,
      window: 91,
      ceiling: 85,
      level: "warn",
    });
    expect(doppelUsageMeter(view({ tokensToday: 42_000 }))).toBeNull();
  });
});

describe("doppelMeter", () => {
  it("says on hover what the bar stands for, and how doppel paces itself", () => {
    const resetsAtMs = new Date(2026, 11, 4, 15, 0).getTime();
    expect(doppelMeter([view({ planShare: share({ resetsAtMs }) })])!.detail).toBe(
      "doppel and the sessions it started used 3% of your 5h plan window ($1.20 at API prices). The window is 62% used and resets at 15:00. doppel steps aside at 85%. Click to set a budget.",
    );
    expect(
      doppelMeter([view({ planShare: share({ doppelPercent: null }), pace: "saving" })])!.detail,
    ).toBe(
      "How much of your 5h plan window doppel used is not known yet. The window is 62% used. doppel steps aside at 85%. Going easy: half the budget is used. Click to set a budget.",
    );
    expect(
      doppelMeter([
        view({ dailyBudgetCents: 500, spentTodayUsd: 5, pace: "spent", budgetSpent: true }),
      ])!.detail,
    ).toBe(
      "doppel and the sessions it started cost $5.00 in the last 24 hours, of a $5.00 daily budget. Holding back: today's budget is spent. Click to set a budget.",
    );
    expect(doppelMeter([view()])!.detail).toBe("Click to set a budget.");
    expect(doppelMeter([])).toBeNull();
  });

  it("is one for every project: the tightest pace, and what all of them used", () => {
    const shared = { dailyBudgetCents: 500, spentTodayUsd: 2.6 } as const;
    const views = [
      view({ projectSlug: "a", ...shared, pace: "full", tokensToday: 1000 }),
      view({ projectSlug: "b", ...shared, pace: "low", tokensToday: 2000 }),
    ];
    const meter = doppelMeter(views)!;
    expect(meter.text).toBe("$2.60 of $5.00 today");
    expect(meter.bar).toMatchObject({ percent: 52, level: "warn" });
    // The same whichever project is open.
    expect(doppelMeter([...views].reverse())).toEqual(meter);
    // Tokens and each project's own cost add up.
    const unpriced = [view({ tokensToday: 30_000 }), view({ tokensToday: 12_000 })];
    expect(doppelMeter(unpriced)!.text).toBe("42k tokens today");
    const priced = [view({ costTodayUsd: 0.1 }), view({ costTodayUsd: 0.25 })];
    expect(doppelMeter(priced)!.text).toBe("$0.35 today");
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
    // The run cap is not the dollar budget: each says which it is.
    expect(doppelSkipLabel("daily_cap")).toBe("today's runs for this project are used up");
    expect(doppelSkipLabel("budget_spent")).toBe(
      "today's budget is spent, so doppel is holding back — change it in Settings → doppel",
    );
    expect(doppelSkipLabel("no_harness")).toContain("Claude Code");
    expect(doppelSkipLabel("already_running")).toContain("try again");
    expect(doppelSkipLabel("plan_nearly_used")).toContain("holding back");
    // Pacing is not holding back: it saves the rest of the budget for later.
    expect(doppelSkipLabel("saving_budget")).toBe("saving what is left of your budget");
  });
});

describe("tempo", () => {
  it("puts dependency research in the plan stage", () => {
    expect(doppelStage(item({ watch: "dependencies", kind: "next" }))).toBe("plan");
    expect(doppelStage(item({ watch: "dependencies", kind: "risk" }))).toBe("plan");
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
      "doppel recommends investigating this",
    );
    expect(doppelRecommendation(item({ recommended: "fix" }), v)).toBe(
      "doppel recommends fixing this",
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

  it("offers by the settings in force for the project, not the global ones", () => {
    const projectConfig = (settings: DoppelSettings): DoppelProjectConfig => ({
      enabled: true,
      paused: false,
      settings,
      local: true,
      repo: false,
      overridden: [],
      ignored: [],
    });
    const global = view().settings;
    // Switched off by the project file: the backend would refuse, so not offered.
    const offHere = view({
      projectConfig: projectConfig({ ...global, research: "off", fix: "off" }),
    });
    expect(doppelActions(item({ kind: "risk", recommended: "fix" }), offHere)).toEqual({
      primary: "start",
      others: [],
    });
    expect(doppelRecommendation(item({ recommended: "research" }), offHere)).toBeNull();
    // Off globally but on for this project: offered.
    const onHere = view({
      settings: { ...global, research: "off", fix: "off" },
      projectConfig: projectConfig({ ...global, research: "ask", fix: "ask" }),
    });
    expect(doppelActions(item({ kind: "risk" }), onHere)).toEqual({
      primary: "investigate",
      others: ["start", "fix"],
    });
  });
});

describe("what arrives", () => {
  it("toasts risks and what sits in review, ship and operate; the rest only counts as new", () => {
    expect(doppelToastworthy(item({ kind: "risk" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "pull_requests" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "ci" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "issues" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "ideas" }))).toBe(false);
    expect(doppelToastworthy(item({ kind: "next" }))).toBe(false);
    expect(doppelToastworthy(item({ watch: "dependencies", kind: "next" }))).toBe(false);
    expect(doppelToastworthy(item())).toBe(false);
  });

  it("finds new cards and doppel's answers since the last look, not restored ones", () => {
    const before = doppelSnapshot(
      view({
        closed: [item({ id: "old111", status: "dismissed", kind: "risk" })],
        thread: [{ seq: 1, atMs: 1, role: "user", text: "why?" }],
      }),
    );
    const after = view({
      items: [
        item({ id: "old111", kind: "risk" }), // restored: not news
        item({ id: "new111", kind: "risk", title: "CVE" }),
        item({ id: "new222", kind: "next", title: "A plan" }), // counts as new only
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
    expect(found.handled).toEqual([]);
  });

  it("notices a card that was handled since, once", () => {
    const working = item({ id: "fix111", status: "claimed" });
    const before = doppelSnapshot(view({ items: [working] }));
    const done = view({ closed: [{ ...working, status: "done" }] });
    expect(doppelArrivals(before, done).handled.map((i) => i.id)).toEqual(["fix111"]);
    // Already done at the last look: not news again.
    expect(doppelArrivals(doppelSnapshot(done), done).handled).toEqual([]);
    // Dismissed is not handled.
    const dismissed = view({ closed: [{ ...working, status: "dismissed" }] });
    expect(doppelArrivals(before, dismissed).handled).toEqual([]);
  });

  it("puts the most pressing card on the toast, else doppel's latest answer", () => {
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

  it("runs a card's recommended action from outside the chat", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_research") throw "daily_cap";
      return null;
    });
    const args = { slug: "p", rootPath: "/repo", view: view(), item: item() };
    expect(await performDoppelAction("investigate", args)).toBe(
      "today's runs for this project are used up",
    );
    const s = spawns();
    expect(await performDoppelAction("start", args)).toBeNull();
    s.stop();
    expect(s.detail[0]).toMatchObject({ projectSlug: "p", worktreeId: "/repo" });
  });

  it("resolves with what went wrong when recording a started session fails", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_item_started") throw "ledger is locked";
      return null;
    });
    const s = spawns();
    const args = { slug: "p", rootPath: "/repo", view: view(), item: item() };
    await expect(performDoppelAction("start", args)).resolves.toBe("ledger is locked");
    s.stop();
    expect(s.detail).toHaveLength(1);
  });
});

describe("sessions doppel started", () => {
  it("are found by their session id, open or closed, only when doppel dispatched them", () => {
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
    // Claimed by a session the user started on their own: not doppel's.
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

  it("the all-clear line keeps projects apart", () => {
    const names: Record<string, string> = { shop: "Shop", raum: "raum" };
    const receipt = doppelReceipt(
      [
        view({
          projectSlug: "shop",
          checkedAtMs: { issues: NOW - 60_000, ci: NOW - 60_000 },
          blind: { ci: "gh is not signed in" },
        }),
        view({
          projectSlug: "raum",
          checkedAtMs: { ci: NOW - 120_000 },
          blind: { audit: "gh is not signed in" },
        }),
      ],
      NOW,
      (slug) => names[slug] ?? slug,
    );
    // CI is blind in Shop only: raum's answer still counts.
    expect(receipt).toEqual({
      line: "All clear · checked CI and issues 1m ago",
      blind: "Could not see: audits on raum and CI on Shop (gh is not signed in)",
    });
  });
});

describe("getting to know the project", () => {
  const line = (h: ReturnType<typeof hydration> | undefined) =>
    doppelHydrationLine({ hydration: h }, NOW);

  it("says in one sentence where it is, for every state", () => {
    expect(line(hydration("pending"))).toBe("It has not studied this project yet.");
    expect(line(hydration("waiting", { reason: "the plan is nearly used." }))).toBe(
      "Waiting to study this project — the plan is nearly used.",
    );
    expect(line(hydration("waiting"))).toBe("Waiting to study this project.");
    expect(line(hydration("running", { phase: "files" }))).toBe(
      "Studying this project — reading its files…",
    );
    expect(line(hydration("running", { phase: "chats" }))).toBe(
      "Studying this project — reading its chats…",
    );
    expect(line(hydration("running"))).toBe("Studying this project…");
    expect(
      line(
        hydration("done", {
          startedAtMs: NOW - 3 * 3_600_000,
          finishedAtMs: NOW - 2 * 3_600_000,
          sessionsRead: 31,
          filesRead: 4,
        }),
      ),
    ).toBe("Studied 2h ago · 31 chats · 4 files");
    expect(line(hydration("failed", { reason: "no harness is installed" }))).toBe(
      "Could not study this project — no harness is installed. It will try again.",
    );
    expect(line(hydration("failed"))).toBe("Could not study this project. It will try again.");
  });

  it("says when it last studied, how much it read, and what it could not", () => {
    expect(
      line(hydration("done", { finishedAtMs: NOW - 20_000, sessionsRead: 1, filesRead: 1 })),
    ).toBe("Studied just now · 1 chat · 1 file");
    expect(
      line(
        hydration("done", {
          finishedAtMs: NOW - 3 * 86_400_000,
          sessionsRead: 0,
          filesRead: 2,
          reason: "OpenCode sessions could not be read",
        }),
      ),
    ).toBe("Studied 3d ago · 0 chats · 2 files · OpenCode sessions could not be read");
  });

  it("reads an older backend that does not say as not studied yet", () => {
    expect(line(undefined)).toBe("It has not studied this project yet.");
    expect(
      doppelGettingToKnow(view({ knowledge: { facts: [], probes: [], lastStudyMs: 0 } })),
    ).toBe(null);
  });

  it("tells the empty inbox what it is reading, or why it waits", () => {
    const at = (h: ReturnType<typeof hydration>, over: Parameters<typeof view>[0] = {}) =>
      doppelGettingToKnow(
        view({ knowledge: { facts: [], probes: [], lastStudyMs: 0, hydration: h }, ...over }),
      );
    expect(at(hydration("pending"))).toBe(null);
    expect(at(hydration("done", { finishedAtMs: NOW }))).toBe(null);
    expect(at(hydration("failed"))).toBe(null);
    expect(at(hydration("running", { phase: "chats" }))).toBe(
      "Getting to know this project — reading its chats…",
    );
    expect(at(hydration("running"))).toBe("Getting to know this project…");
    expect(at(hydration("waiting", { reason: "no harness is installed" }))).toBe(
      "Waiting to get to know this project — no harness is installed.",
    );
    // Before the backend says so, the studying activity tells.
    expect(
      at(hydration("pending"), {
        activity: [activity("studying", { detail: "reading 31 chats" })],
      }),
    ).toBe("Getting to know this project — reading 31 chats…");
    expect(at(hydration("pending"), { activity: [activity("looking")] })).toBe(null);
  });

  it("groups what it knows by topic, in a fixed order, other topics and notes last", () => {
    const fact = (id: string, topic: string): DoppelFact => ({ id, topic, text: id, atMs: 1 });
    const groups = doppelFactGroups([
      fact("n1", "note"),
      fact("d1", "deploy"),
      fact("c1", "ci"),
      fact("p1", "purpose"),
      fact("d2", "Deploy"),
      fact("x1", ""),
      fact("v1", "variable"),
      fact("s1", "state"),
      fact("h1", "history"),
      fact("o1", "on_call"),
    ]);
    expect(groups.map((g) => [g.label, g.facts.map((f) => f.id)])).toEqual([
      ["What it is", ["p1"]],
      ["Where things stand", ["s1"]],
      ["History", ["h1"]],
      ["Deployment", ["d1", "d2"]],
      ["Variables it needs", ["v1"]],
      ["Ci", ["c1"]],
      ["On call", ["o1"]],
      ["Notes", ["n1", "x1"]],
    ]);
    expect(doppelFactGroups([])).toEqual([]);
  });
});

describe("the face", () => {
  it("wears its presence as a mood", () => {
    expect(doppelMood("off")).toBe("asleep");
    expect(doppelMood("paused")).toBe("asleep");
    expect(doppelMood("thinking")).toBe("thinking");
    expect(doppelMood("attention")).toBe("attention");
    expect(doppelMood("idle")).toBe("idle");
  });

  it("opens the chat, with the cursor in the message box when asked", () => {
    openDoppelInbox();
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false });
    openDoppelInbox({ focusComposer: true });
    expect(doppelInbox()).toEqual({ open: true, focusComposer: true });
    // Each opening says it all: nothing carries over from the one before.
    openDoppelInbox();
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false });
    closeDoppelInbox();
    expect(doppelInbox()).toEqual({ open: false, focusComposer: false });
  });

  it("picks the single most important open card across projects", () => {
    const a = view({
      projectSlug: "a",
      items: [
        item({ id: "idea", watch: "ideas", kind: "next" }),
        item({ id: "taken", kind: "risk", status: "claimed" }),
      ],
    });
    const b = view({ projectSlug: "b", items: [item({ id: "ci", watch: "ci", kind: "risk" })] });
    const off = view({
      projectSlug: "c",
      enabled: false,
      items: [item({ id: "x", kind: "risk" })],
    });
    const top = doppelTopCard([a, b, off], "a");
    expect(top?.item.id).toBe("ci");
    expect(top?.view.projectSlug).toBe("b");
    expect(top?.others).toBe(1);
    expect(doppelTopCard([view()], "p")).toBeNull();
  });

  it("says what each action does, and when a fix is never started on its own", () => {
    const v = view({ harness: "codex", strongHarness: "claude-code", strongRunsToday: 2 });
    expect(doppelActionTitle("start", item(), v)).toContain("Opens a Codex session here");
    expect(doppelActionTitle("investigate", item(), v)).toContain("2 of 6 used today");
    expect(doppelActionTitle("fix", item({ outsideInput: true }), v)).toContain(
      "Never started automatically",
    );
    expect(doppelActionNote("fix", item({ outsideInput: true }))).toBe(
      "never started automatically",
    );
    expect(doppelActionNote("start", item({ outsideInput: true }))).toBeNull();
  });

  it("introduces itself once, whichever surface it was read on", () => {
    expect(doppelIntroRead()).toBe(false);
    markDoppelIntroRead();
    expect(doppelIntroRead()).toBe(true);
    expect(localStorage.getItem("raum:doppel-intro-read")).toBe("1");
    localStorage.removeItem("raum:doppel-intro-read");
  });
});

describe("the first look", () => {
  it("is due once for a project it has never looked at and could look at now", () => {
    expect(doppelNeedsFirstLook(view({ projectSlug: "fresh1" }))).toBe(true);
    expect(doppelNeedsFirstLook(view({ projectSlug: "fresh1", enabled: false }))).toBe(false);
    expect(doppelNeedsFirstLook(view({ projectSlug: "fresh1", paused: true }))).toBe(false);
    expect(doppelNeedsFirstLook(view({ projectSlug: "fresh1", harness: null }))).toBe(false);
    expect(doppelNeedsFirstLook(view({ projectSlug: "fresh1", running: true }))).toBe(false);
    const looked = view({
      projectSlug: "fresh1",
      lastRun: {
        atMs: 1,
        strong: false,
        model: "m",
        durationMs: 1,
        outcome: "nothing",
        added: 0,
        resolved: 0,
      },
    });
    expect(doppelNeedsFirstLook(looked)).toBe(false);
    markDoppelFirstLookStarted("fresh1");
    expect(doppelNeedsFirstLook(view({ projectSlug: "fresh1" }))).toBe(false);
    localStorage.removeItem("raum:doppel-first-look:fresh1");
  });
});

const brief = (over: Partial<DoppelBriefing> = {}): DoppelBriefing => ({
  sinceMs: NOW - 3 * 3600_000,
  untilMs: NOW,
  looks: 14,
  costMicros: 31_000,
  raised: [],
  handled: [],
  merged: [],
  checked: watches("p", "pull_requests", "ci", "issues"),
  blind: [],
  duties: [],
  closed: [],
  ...over,
});
/** The same watches, in one project. */
function watches(projectSlug: string, ...ids: string[]) {
  return ids.map((watch) => ({ projectSlug, watch }));
}
const briefItem = (over: Partial<DoppelBriefing["raised"][number]> = {}) => ({
  projectSlug: "p",
  id: "ab12cd",
  title: "CI is red on main",
  kind: "risk" as const,
  status: "open" as const,
  ...over,
});

describe("while you were away", () => {
  it("is due after half an hour away, once per absence", () => {
    const left = NOW - DOPPEL_AWAY_MS;
    expect(doppelBriefingDue(left, NOW, null)).toBe(true);
    expect(doppelBriefingDue(left, NOW, left)).toBe(false);
    expect(doppelBriefingDue(NOW - DOPPEL_AWAY_MS + 1, NOW, null)).toBe(false);
    expect(doppelBriefingDue(null, NOW, null)).toBe(false);
  });

  it("counts as handled only what got done, each merged fix once", () => {
    const b = brief({
      handled: [
        briefItem({
          id: "h1",
          title: "Bump tauri",
          status: "done",
          why: "pull request #412 merged",
        }),
        briefItem({ id: "h2", title: "Retry test", status: "done", why: "verified gone" }),
        briefItem({ id: "h3", title: "Noise", status: "dismissed", why: "dismissed by you" }),
        briefItem({ id: "h4", title: "Old", status: "retired", why: "no longer relevant" }),
      ],
      merged: [
        // The fix behind h1: already counted as its card.
        { projectSlug: "p", number: 412, url: "https://x/412", title: "Bump tauri" },
        // A Dependabot bump doppel merged itself.
        { projectSlug: "p", number: 77, url: "https://x/77", title: "Bump serde to 1.0.220" },
      ],
    });
    const wins = doppelBriefingWins(b);
    expect(wins.done.map((i) => i.id)).toEqual(["h1", "h2"]);
    expect(wins.merged.map((pr) => pr.number)).toEqual([77]);
    expect(wins.count).toBe(3);
    // What the user dismissed is not a reward, and alone it is not news either.
    const dismissedOnly = brief({ handled: [briefItem({ status: "dismissed" })] });
    expect(doppelBriefingReaction(dismissedOnly)).toBeNull();
    expect(doppelBriefingQuiet(dismissedOnly)).toBe(true);
  });

  it("leads with what it handled, then what needs you, what it checked and what it cost", () => {
    const b = brief({
      handled: [briefItem({ id: "h1", title: "Bump tauri", status: "done" })],
      merged: [{ projectSlug: "p", number: 413, url: "https://x/413", title: "Bump serde" }],
      raised: [briefItem(), briefItem({ id: "r2", status: "claimed" })],
      blind: watches("p", "audit", "ci"),
      checked: watches("p", "pull_requests", "ci", "issues"),
    });
    expect(doppelBriefingLines(b)).toEqual({
      away: "3h",
      handled: "Handled 2",
      needs: "1 new needs you",
      followed: null,
      byProject: [],
      // A watch it could not read is not counted as checked.
      checked: "Checked pull requests and issues",
      blind: "Could not see CI and audits",
      cost: "14 looks · $0.03",
      closed: [],
    });
    expect(doppelBriefingSummary(b)).toBe("While you were away (3h): handled 2 · 1 new needs you");
    expect(doppelBriefingReaction(b)).toBe("cheer");
  });

  it("one project reads as before", () => {
    const b = brief({
      checked: watches("p", "ci", "issues"),
      blind: watches("p", "audit"),
    });
    const lines = doppelBriefingLines(b, (slug) => `name of ${slug}`);
    expect(lines.checked).toBe("Checked CI and issues");
    expect(lines.blind).toBe("Could not see audits");
  });

  it("briefing names the project a watch could not be seen in", () => {
    const names: Record<string, string> = { a: "shop", b: "raum" };
    const b = brief({
      // CI could not be read in shop, but answered in raum.
      checked: [...watches("b", "ci", "issues"), ...watches("a", "issues")],
      blind: [...watches("a", "ci"), ...watches("b", "dependabot_prs")],
    });
    const lines = doppelBriefingLines(b, (slug) => names[slug] ?? slug);
    expect(lines.checked).toBe("Checked CI and issues");
    expect(lines.blind).toBe("Could not see Dependabot on raum, CI on shop");
  });

  it("calls an absence where nothing was raised or handled quiet", () => {
    const b = brief({ costMicros: 0, looks: 1 });
    expect(doppelBriefingQuiet(b)).toBe(true);
    expect(doppelBriefingQuiet(brief({ raised: [briefItem()] }))).toBe(false);
    expect(doppelBriefingLines(b).cost).toBe("1 look");
    expect(doppelBriefingReaction(b)).toBeNull();
    expect(doppelBriefingReaction(brief({ raised: [briefItem()] }))).toBe("perk");
    expect(doppelBriefingLines(brief({ costMicros: 2_000 })).cost).toBe("14 looks · $<0.01");
  });

  it("doppelBriefingSummary leads with the closed span", () => {
    const at = (h: number, m = 0) => new Date(2026, 11, 3, h, m).getTime();
    const b = brief({
      sinceMs: at(1),
      untilMs: at(10),
      handled: [briefItem({ id: "h1", title: "Bump tauri", status: "done" })],
      closed: [{ fromMs: at(2), toMs: at(8, 30) }],
    });
    expect(doppelBriefingSummary(b)).toBe(
      "While you were away (9h): raum was closed for 6h · handled 1",
    );
    expect(doppelBriefingLines(b).closed).toEqual([
      "raum was closed from 02:00 to 08:30; nothing was watched then.",
    ]);
    const closedOnly = brief({
      sinceMs: at(1),
      untilMs: at(10),
      closed: [{ fromMs: at(2), toMs: at(8, 30) }],
    });
    // Nothing else happened: a quiet return gets no briefing, so that raum
    // was closed is not said either.
    expect(doppelBriefingQuiet(closedOnly)).toBe(true);
    // No gap: reads as before.
    expect(doppelBriefingLines(brief()).closed).toEqual([]);
  });

  it("asks the backend with the exact command names, and survives it being absent", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_briefing_since") return NOW - 3600_000;
      if (cmd === "doppel_briefing") return brief();
      return null;
    });
    expect(await doppelBriefingSince()).toBe(NOW - 3600_000);
    expect(await fetchDoppelBriefing(null, 5)).toEqual(brief());
    expect(invoke).toHaveBeenCalledWith("doppel_briefing", { projectSlug: null, sinceMs: 5 });
    await setDoppelPresence(false);
    expect(invoke).toHaveBeenCalledWith("doppel_presence", { focused: false });
    invoke.mockImplementation(async () => {
      throw "unknown command";
    });
    expect(await doppelBriefingSince()).toBeNull();
    expect(await fetchDoppelBriefing("p", 5)).toBeNull();
    await expect(setDoppelPresence(true)).resolves.toBeUndefined();
  });
});

const source = (over: Partial<DoppelSource> = {}): DoppelSource => ({
  id: "custom.migrations",
  kind: "watch",
  label: "migrations",
  stage: "ship",
  origin: "repo",
  outsideWritten: true,
  status: "needs_consent",
  consentHash: "migrations-definition",
  command: "ls migrations",
  everyMinutes: 30,
  report: "change",
  ...over,
});

describe("custom watches, routines and project settings", () => {
  it("files a card under the stage its watch or routine declared", () => {
    expect(doppelStage(item({ watch: "custom.migrations", kind: "next" }))).toBe("plan");
    expect(
      doppelStage(item({ watch: "custom.migrations", kind: "next", sourceStage: "operate" })),
    ).toBe("operate");
    // And interrupts accordingly: an operate card from a routine toasts.
    expect(doppelToastworthy(item({ kind: "next", sourceStage: "operate" }))).toBe(true);
    expect(doppelToastworthy(item({ watch: "ci", sourceStage: "ideate" }))).toBe(false);
  });

  it("treats a repository watch waiting for an OK as something that needs you", () => {
    const waiting = view({ sources: [source()] });
    expect(doppelConsentRequests(waiting).map((s) => s.id)).toEqual(["custom.migrations"]);
    expect(doppelPresence(waiting)).toBe("attention");
    expect(doppelOverview([waiting], "p").line).toBe("all quiet · 1 waiting for your OK");
    // A single card is no longer the only thing that needs you.
    expect(doppelOverview([view({ sources: [source()], items: [item()] })], "p").line).toBe(
      "1 open · 1 waiting for your OK",
    );
    expect(doppelConsentRequests(view({ sources: [source({ status: "active" })] }))).toEqual([]);
    expect(doppelConsentRequests(view())).toEqual([]);
  });

  it("is off or paused where a project file says so", () => {
    const base = view().settings;
    const cfg = (over: object) => ({
      enabled: true,
      paused: false,
      settings: base,
      local: true,
      repo: false,
      overridden: [],
      ignored: [],
      ...over,
    });
    expect(doppelPresence(view({ projectConfig: cfg({ enabled: false }) }))).toBe("off");
    expect(doppelPresence(view({ projectConfig: cfg({ paused: true }) }))).toBe("paused");
    expect(doppelPresence(view({ projectConfig: cfg({}) }))).toBe("idle");
  });

  it("answers consent through the backend, and says why when it cannot", async () => {
    expect(await setDoppelSourceConsent("p", source(), true)).toBeNull();
    expect(invoke).toHaveBeenCalledWith("doppel_source_consent", {
      projectSlug: "p",
      id: "custom.migrations",
      consentHash: "migrations-definition",
      allow: true,
    });
    expect(await setDoppelSourceConsent("p", source({ consentHash: undefined }), false)).toBe(
      "could not identify the definition to allow",
    );
    invoke.mockImplementation(async () => {
      throw "project.toml does not parse, so it was left alone";
    });
    expect(await setDoppelSourceConsent("p", source(), false)).toBe(
      "project.toml does not parse, so it was left alone",
    );
  });
});

describe("what doppel may do on its own", () => {
  it("answers its question through the backend", async () => {
    expect(await setDoppelPermission("p", "fix", "auto")).toBeNull();
    expect(await setDoppelPermission("q", "research", "keep_asking")).toBeNull();
    expect(invoke.mock.calls).toEqual([
      ["doppel_permission_set", { projectSlug: "p", capability: "fix", answer: "auto" }],
      [
        "doppel_permission_set",
        { projectSlug: "q", capability: "research", answer: "keep_asking" },
      ],
    ]);
  });

  it("says why it could not", async () => {
    invoke.mockImplementation(async () => {
      throw "project.toml does not parse, so it was left alone";
    });
    expect(await setDoppelPermission("p", "fix", "auto")).toBe(
      "project.toml does not parse, so it was left alone",
    );
    invoke.mockImplementation(async () => {
      throw { code: 500 };
    });
    expect(await setDoppelPermission("p", "fix", "auto")).toBe("could not change that");
  });

  it("names every capability in words that fit “may I … on my own?” and “it may …”", () => {
    expect(DOPPEL_CAPABILITY_LABEL).toEqual({
      research: "start investigations",
      fix: "start fixes in a new worktree",
      observe: "run the read-only health checks it proposes",
    });
  });
});

describe("doppel's OS banners", () => {
  it("name a project where other banners name a session", () => {
    expect(doppelBannerProject("doppel:alpha")).toBe("alpha");
    expect(doppelBannerProject("doppel:")).toBeNull();
    expect(doppelBannerProject("raum-codex-1")).toBeNull();
  });
});

describe("the conversation", () => {
  const probe = (id: string, status: DoppelProbe["status"]): DoppelProbe => ({
    id,
    command: `check ${id}`,
    purpose: "",
    status,
    createdAtMs: 1,
    lastRunMs: 0,
    lastOutput: "",
  });

  it("shows a card that joined another inside that one's job", () => {
    const v = view({
      thread: [{ seq: 1, atMs: NOW - 1000, role: "doppel", text: "Test added.", itemId: "join11" }],
      items: [
        item({
          id: "host11",
          joined: [{ id: "join11", title: "Add the test", why: "", prompt: "" }],
        }),
      ],
      closed: [item({ id: "join11", status: "retired", joinedInto: "host11" })],
    });
    const t = doppelTimeline([v]);
    expect(t.map((e) => e.key)).toEqual(["p:j:i:host11"]);
    const job = t[0]!.kind === "job" ? t[0]!.job : undefined;
    expect(job?.messages.map((m) => m.seq)).toEqual([1]);
    // Its host gone from the view, it is its own job again.
    const alone = doppelTimeline([
      view({ closed: [item({ id: "join11", status: "retired", joinedInto: "host11" })] }),
    ]);
    expect(alone.map((e) => e.key)).toEqual(["p:j:i:join11"]);
  });

  it("is in time order: messages, and each piece of work where it last changed", () => {
    const v = view({
      thread: [
        { seq: 1, atMs: NOW - 5000, role: "user", text: "Anything?" },
        { seq: 2, atMs: NOW - 4000, role: "doppel", text: "Looking." },
        { seq: 3, atMs: NOW - 1000, role: "doppel", text: "Done." },
      ],
      // Raised before the last message, touched after it: shown where raised.
      items: [item({ id: "card11", createdAtMs: NOW - 3000, updatedAtMs: NOW })],
      // Raised long ago, closed in between: shown where it closed.
      closed: [
        item({ id: "gone11", status: "done", createdAtMs: NOW - 9000, updatedAtMs: NOW - 2000 }),
      ],
    });
    const t = doppelTimeline([v]);
    expect(t.map((e) => e.key)).toEqual([
      "p:m:1",
      "p:m:2",
      "p:j:i:card11",
      "p:j:i:gone11",
      "p:m:3",
    ]);
    expect(t.map((e) => e.atMs)).toEqual([
      NOW - 5000,
      NOW - 4000,
      NOW - 3000,
      NOW - 2000,
      NOW - 1000,
    ]);
    expect(t.map((e) => e.kind)).toEqual(["message", "message", "job", "job", "message"]);
    expect(t.map(doppelEntrySide)).toEqual(["user", "doppel", "doppel", "doppel", "doppel"]);

    // A line doppel writes about a card moves its job to then; it is no
    // row of its own.
    const later = doppelTimeline([
      {
        ...v,
        thread: [
          ...v.thread,
          { seq: 4, atMs: NOW - 500, role: "event", text: "Opened #3", itemId: "card11" },
        ],
      },
    ]);
    expect(later.map((e) => e.key)).toEqual([
      "p:m:1",
      "p:m:2",
      "p:j:i:gone11",
      "p:m:3",
      "p:j:i:card11",
    ]);
    expect(later.at(-1)!.atMs).toBe(NOW - 500);
  });

  it("doppelTimeline: older pages merge in order without duplicates", () => {
    const v = view({
      thread: [
        { seq: 41, atMs: NOW - 2000, role: "user", text: "stop flagging lint" },
        { seq: 42, atMs: NOW - 1000, role: "doppel", text: "Noted for p: Stop flagging lint" },
      ],
      effects: [effect({ id: 9, messageSeq: 41, receiptSeq: 42, kind: "instruction" })],
    });
    const older = {
      p: [
        // The second page loaded: older still.
        {
          messages: [{ seq: 2, atMs: NOW - 9000, role: "user" as const, text: "hi" }],
          effects: [],
          atStart: true,
        },
        {
          messages: [
            { seq: 3, atMs: NOW - 8000, role: "user" as const, text: "add a card" },
            { seq: 4, atMs: NOW - 7000, role: "doppel" as const, text: "Added a card: X" },
            // Also in the view, which is newer: the view's copy is shown.
            { seq: 41, atMs: NOW - 2000, role: "user" as const, text: "old copy" },
          ],
          effects: [
            effect({ id: 5, messageSeq: 3, receiptSeq: 4 }),
            effect({ id: 9, messageSeq: 41, receiptSeq: 42, state: "awaiting" }),
          ],
          atStart: false,
        },
      ],
    };
    const t = doppelTimeline([v], older);
    expect(t.map((e) => e.key)).toEqual(["p:m:2", "p:m:3", "p:m:4", "p:m:41", "p:m:42"]);
    const rows = t.flatMap((e) => (e.kind === "message" ? [e] : []));
    expect(rows[3]!.message.text).toBe("stop flagging lint");
    // Effects hang on the row that reports them, once.
    expect(rows.map((r) => r.effects.map((e) => e.id))).toEqual([[], [], [5], [], [9]]);
    expect(rows[4]!.effects[0]!.state).toBe("applied");
    // Another project's pages stay with it.
    expect(doppelTimeline([v], { q: older.p }).length).toBe(2);
  });

  it("keeps the thread's order among messages sent at the same moment", () => {
    const t = doppelTimeline([
      view({
        thread: [
          { seq: 7, atMs: NOW, role: "doppel", text: "Second." },
          { seq: 6, atMs: NOW, role: "user", text: "First." },
        ],
      }),
    ]);
    expect(t.map((e) => e.key)).toEqual(["p:m:6", "p:m:7"]);
  });

  it("interleaves every project's conversation by time", () => {
    const a = view({
      projectSlug: "a",
      thread: [{ seq: 1, atMs: NOW - 1000, role: "doppel", text: "From a." }],
    });
    const b = view({
      projectSlug: "b",
      items: [item({ id: "bcard1", createdAtMs: NOW - 2000 })],
      thread: [{ seq: 1, atMs: NOW, role: "doppel", text: "From b." }],
    });
    const t = doppelTimeline([a, b]);
    expect(t.map((e) => e.key)).toEqual(["b:j:i:bcard1", "a:m:1", "b:m:1"]);
    expect(t.map((e) => e.slug)).toEqual(["b", "a", "b"]);
  });

  it("puts what doppel wrote about a piece of work into it, and keeps the conversation", () => {
    const followed = (over: Partial<DoppelDuty>): DoppelDuty => ({
      id: "d1",
      kind: "verify",
      state: "open",
      nextActor: "doppel",
      title: "cargo test on main",
      result: null,
      dueMs: null,
      retryAtMs: null,
      itemId: null,
      createdAtMs: NOW - 9000,
      updatedAtMs: NOW - 9000,
      closedAtMs: null,
      link: null,
      checkedAtMs: NOW,
      actions: [],
      standing: false,
      coveredBy: null,
      ...over,
    });
    const v = view({
      items: [item({ id: "card11", title: "CI is red", createdAtMs: NOW - 2000 })],
      closed: [item({ id: "gone11", status: "dismissed", updatedAtMs: NOW - 100 })],
      duties: [followed({ id: "d1" })],
      thread: [
        { seq: 1, atMs: NOW - 2000, role: "event", text: "New: CI is red", itemId: "card11" },
        { seq: 2, atMs: NOW - 1500, role: "event", text: "New: Old thing", itemId: "gone11" },
        // A card no longer shown (pruned): its line is all that is left of it.
        { seq: 3, atMs: NOW - 1200, role: "event", text: "New: Pruned", itemId: "pruned" },
        { seq: 4, atMs: NOW - 1000, role: "event", text: "Claimed: CI is red", itemId: "card11" },
        { seq: 5, atMs: NOW - 900, role: "doppel", text: "The build fails.", itemId: "card11" },
        // doppel's answer to the user stays the conversation.
        {
          seq: 6,
          atMs: NOW - 800,
          role: "doppel",
          text: "It is red.",
          itemId: "card11",
          replyTo: 0,
        },
        // A duty doppel follows, live or settled.
        { seq: 7, atMs: NOW - 700, role: "doppel", text: "Running it.", dutyId: "d1" },
        { seq: 8, atMs: NOW - 600, role: "doppel", text: "Not confirmed.", dutyId: "d2" },
      ],
    });
    const t = doppelTimeline([v]);
    expect(t.flatMap((e) => (e.kind === "message" ? [e.message.seq] : []))).toEqual([3, 6]);
    const jobs = new Map(t.flatMap((e) => (e.kind === "job" ? [[e.job.id, e.job] as const] : [])));
    // Each where it last changed: the closed card where it closed.
    expect([...jobs.keys()]).toEqual(["i:card11", "d:d1", "d:d2", "i:gone11"]);
    expect(jobs.get("i:card11")!.messages.map((m) => m.seq)).toEqual([1, 4, 5]);
    expect(jobs.get("i:gone11")!.messages.map((m) => m.seq)).toEqual([2]);
    expect(jobs.get("d:d1")!.duty?.id).toBe("d1");
    expect(jobs.get("d:d2")!.duty).toBeUndefined();

    // Where each stands.
    const state = (id: string) => doppelJobState(jobs.get(id)!, v);
    expect(["i:card11", "i:gone11", "d:d1", "d:d2"].map(state)).toEqual([
      "needs",
      "closed",
      "working",
      "settled",
    ]);
    expect(doppelJobStateLabel(jobs.get("i:gone11")!, "closed")).toBe("Dismissed");
    expect(doppelJobStateLabel(jobs.get("d:d2")!, "settled")).toBe("");
    const claimed = { ...jobs.get("i:card11")!, item: item({ id: "card11", status: "claimed" }) };
    expect(doppelJobState(claimed, v)).toBe("working");
    const investigated = doppelJobState(jobs.get("i:card11")!, { ...v, researching: ["card11"] });
    expect(investigated).toBe("working");
    const owed = { ...jobs.get("d:d1")!, duty: followed({ nextActor: "developer" }) };
    expect(doppelJobState(owed, v)).toBe("needs");
    const agent = { ...jobs.get("d:d1")!, duty: followed({ nextActor: "agent" }) };
    expect(doppelJobStateLabel(agent, doppelJobState(agent, v))).toBe("Waiting on the agent");
  });

  it("puts what the repository asks to run last, and has no row for a proposed check", () => {
    const a = view({
      projectSlug: "a",
      sources: [source()],
      knowledge: {
        facts: [],
        lastStudyMs: 0,
        probes: [probe("p1", "proposed"), probe("p2", "allowed"), probe("p3", "denied")],
      },
      // Even after something newer.
      thread: [{ seq: 1, atMs: NOW + 60_000, role: "doppel", text: "Later." }],
    });
    const b = view({
      projectSlug: "b",
      items: [item({ createdAtMs: NOW })],
      knowledge: { facts: [], lastStudyMs: 0, probes: [probe("p4", "proposed")] },
    });
    const t = doppelTimeline([a, b]);
    expect(t.map((e) => e.key)).toEqual(["b:j:i:ab12cd", "a:m:1", "a:c:custom.migrations"]);
    expect(t.map((e) => e.kind)).not.toContain("probe");
    expect(doppelEntrySide(t[2]!)).toBe("doppel");
    // An allowed watch asks nothing, and a proposed check asks only through
    // the check question.
    expect(
      doppelTimeline([view({ sources: [source({ status: "active" })], knowledge: a.knowledge })]),
    ).toEqual([]);
  });

  it("doppelTimeline places the check question at askedMs", () => {
    const question = {
      id: "q1",
      askedMs: NOW - 2000,
      first: true,
      items: [
        { key: "p1", kind: "status" as const, label: "x", command: "fly status", leftOut: false },
      ],
    };
    const a = view({
      projectSlug: "a",
      thread: [
        { seq: 1, atMs: NOW - 3000, role: "doppel", text: "Before." },
        // The overview it was posted with, at the same moment.
        { seq: 2, atMs: NOW - 2000, role: "doppel", text: "Here is what I understand." },
        { seq: 3, atMs: NOW - 1000, role: "user", text: "After." },
      ],
      knowledge: { facts: [], lastStudyMs: 0, probes: [probe("p1", "proposed")] },
      permissionOffers: [{ capability: "research", times: 4 }],
      checkQuestion: question,
    });
    const t = doppelTimeline([a]);
    expect(t.map((e) => e.key)).toEqual(["a:m:1", "a:m:2", "a:k:q1", "a:m:3", "a:o:research"]);
    const asked = t[2]!;
    expect(asked.atMs).toBe(NOW - 2000);
    expect(asked.kind === "checks" && asked.question).toBe(question);
    expect(doppelEntrySide(asked)).toBe("doppel");
    // Answered (or closed): gone.
    expect(doppelTimeline([view({ projectSlug: "a" })])).toEqual([]);
  });

  it("asks whether it may do something on its own among the questions, before the repository's", () => {
    const a = view({
      projectSlug: "a",
      sources: [source()],
      permissionOffers: [
        { capability: "research", times: 4 },
        { capability: "fix", times: 3 },
      ],
      thread: [{ seq: 1, atMs: NOW, role: "doppel", text: "Hello." }],
    });
    const b = view({ projectSlug: "b", permissionOffers: [{ capability: "observe", times: 5 }] });
    const t = doppelTimeline([a, b]);
    expect(t.map((e) => e.key)).toEqual([
      "a:m:1",
      "a:o:research",
      "a:o:fix",
      "b:o:observe",
      "a:c:custom.migrations",
    ]);
    const offers = t.flatMap((e) => (e.kind === "offer" ? [e] : []));
    expect(offers.map((e) => [e.slug, e.offer.capability, e.offer.times])).toEqual([
      ["a", "research", 4],
      ["a", "fix", 3],
      ["b", "observe", 5],
    ]);
    // A question waits for an answer: it stays at the end, whatever comes later.
    expect(offers.every((e) => e.atMs === Number.MAX_SAFE_INTEGER)).toBe(true);
    expect(offers.map(doppelEntrySide)).toEqual(["doppel", "doppel", "doppel"]);
    // Nothing is asked that the backend does not offer (once answered, it stops).
    expect(doppelTimeline([view()])).toEqual([]);
  });

  it("places doppel's question about where a project stands where it was asked", () => {
    const a = view({
      projectSlug: "a",
      thread: [
        { seq: 1, atMs: NOW - 3000, role: "doppel", text: "Before." },
        { seq: 2, atMs: NOW - 1000, role: "doppel", text: "After." },
      ],
      permissionOffers: [{ capability: "research", times: 4 }],
      situationQuestion: {
        id: "q1",
        text: "v2.1.0 was published on 28 Nov. Do people rely on it?",
        askedMs: NOW - 2000,
      },
    });
    const t = doppelTimeline([a]);
    expect(t.map((e) => e.key)).toEqual(["a:m:1", "a:q:q1", "a:m:2", "a:o:research"]);
    const asked = t[1];
    expect(asked.atMs).toBe(NOW - 2000);
    expect(asked.kind === "situation_question" && asked.question.id).toBe("q1");
    expect(doppelEntrySide(asked)).toBe("doppel");
    // Answered (or closed): gone.
    expect(doppelTimeline([view({ projectSlug: "a" })])).toEqual([]);
  });

  it("says the time of a message on the clock", () => {
    expect(doppelClock(new Date(2026, 11, 3, 9, 5).getTime())).toBe("09:05");
    expect(doppelClock(new Date(2026, 11, 3, 23, 59, 59).getTime())).toBe("23:59");
    expect(doppelClock(new Date(2026, 11, 3, 0, 0).getTime())).toBe("00:00");
  });

  it("names the day by the calendar: today, yesterday, else the date", () => {
    const now = new Date(2026, 11, 3, 0, 30).getTime(); // Thu 3 Dec 2026, just after midnight
    expect(doppelDay(new Date(2026, 11, 3, 0, 0).getTime(), now)).toBe("Today");
    // An hour ago, but the day before.
    expect(doppelDay(new Date(2026, 11, 2, 23, 30).getTime(), now)).toBe("Yesterday");
    expect(doppelDay(new Date(2026, 11, 1, 12, 0).getTime(), now)).toBe("Tue 1 Dec");
    // Another year says which.
    expect(doppelDay(new Date(2025, 11, 31, 12, 0).getTime(), now)).toBe("Wed 31 Dec 2025");
    // A clock running ahead is still today.
    expect(doppelDay(now + 3 * 86_400_000, now)).toBe("Today");
    // Two calendar days, also across a daylight saving change (a 23 h day).
    expect(
      doppelDay(new Date(2026, 2, 28, 23, 0).getTime(), new Date(2026, 2, 30, 0, 30).getTime()),
    ).toBe("Sat 28 Mar");
  });
});

describe("where a project stands", () => {
  const selection = (over: Partial<DoppelSelection> = {}): DoppelSelection => ({
    rung: "demand",
    kind: "respond",
    action: { action: "look" },
    subject: "pull_requests:review:41#d41",
    reason: "pull request #41, opened on 2 Dec, waits for your review",
    because: "pull request #41, opened on 2 Dec, waits for the developer's review",
    evidenceAtMs: NOW,
    guess: false,
    ...over,
  });

  it("doppelSelectionLine formats reason", () => {
    expect(doppelSelectionLine(selection())).toBe(
      "pull request #41, opened on 2 Dec, waits for your review",
    );
    // The user's words, never the prompt's, and no internal names.
    const line = doppelSelectionLine(
      selection({ reason: "  a security alert has been open since 1 Dec " }),
    );
    expect(line).toBe("a security alert has been open since 1 Dec");
    expect(line).not.toContain("—");
    expect(line).not.toContain("demand");
  });

  it("doppelWorkStateLabel distinguishes unknown from idle", () => {
    const now = new Date(2026, 11, 4, 12, 0).getTime();
    const dec2 = new Date(2026, 11, 2, 9, 0).getTime();
    expect(doppelWorkStateLabel({ state: "unknown" }, now)).toBe(
      "Could not tell when it was last worked on.",
    );
    expect(doppelWorkStateLabel({ state: "idle", lastWorkMs: dec2 }, now)).toBe(
      "Last worked on: 2 Dec",
    );
    expect(doppelWorkStateLabel({ state: "none_seen" }, now)).toBe("No work seen yet.");
    expect(doppelWorkStateLabel({ state: "active", lastWorkMs: now - 3_600_000 }, now)).toBe(
      "Worked on: today",
    );
    expect(doppelWorkStateLabel({ state: "active", lastWorkMs: dec2 }, now)).toBe(
      "Last worked on: 2 Dec",
    );
    const lastYear = new Date(2025, 10, 30, 9, 0).getTime();
    expect(doppelWorkStateLabel({ state: "idle", lastWorkMs: lastYear }, now)).toBe(
      "Last worked on: 30 Nov 2025",
    );
  });

  it("reads the picture and sends answers to the backend", async () => {
    invoke.mockClear();
    invoke.mockResolvedValueOnce({ projectSlug: "p", situation: { commitments: [] } });
    await expect(doppelProjectPicture("p")).resolves.toMatchObject({ projectSlug: "p" });
    await doppelSituationAnswer("p", "q1", true);
    await doppelSituationForget("p", "focus");
    expect(invoke.mock.calls).toEqual([
      ["doppel_project_picture", { projectSlug: "p" }],
      ["doppel_situation_answer", { projectSlug: "p", questionId: "q1", yes: true }],
      ["doppel_situation_forget", { projectSlug: "p", id: "focus" }],
    ]);
    invoke.mockRejectedValueOnce("That question was already answered.");
    await expect(doppelSituationAnswer("p", "q1", false)).rejects.toBe(
      "That question was already answered.",
    );
  });
});

describe("duties (plan 40)", () => {
  const duty = (over: Partial<DoppelDuty> = {}): DoppelDuty => ({
    id: "d1",
    kind: "verify",
    state: "open",
    nextActor: "doppel",
    title: "cargo test on main",
    result: null,
    dueMs: null,
    retryAtMs: null,
    itemId: null,
    createdAtMs: NOW - 3 * 3600_000,
    updatedAtMs: NOW - 3600_000,
    closedAtMs: null,
    link: null,
    checkedAtMs: NOW - 4 * 60_000,
    actions: ["done", "drop"],
    standing: false,
    coveredBy: null,
    ...over,
  });
  const failing = (over: Partial<DoppelDuty> = {}) =>
    duty({
      id: "c1",
      kind: "condition",
      title: "CI build is failing on main",
      actions: [],
      standing: true,
      ...over,
    });

  it("doppelReceipt never says All clear while a standing duty is open", () => {
    const checked = { checkedAtMs: { ci: NOW - 60_000 } };
    expect(doppelReceipt([view(checked)], NOW).line).toMatch(/^All clear/);
    const one = doppelReceipt([view({ ...checked, duties: [failing()] })], NOW);
    expect(one.line).toBe("Not all clear · CI build is failing on main since 3h, checked 4m ago");
    // Covered by a fix: named by the fix, and it still counts.
    const fix = duty({ id: "f1", kind: "fix", title: "Fix: CI build", nextActor: "agent" });
    const covered = doppelReceipt(
      [view({ ...checked, duties: [failing({ coveredBy: "f1" }), fix] })],
      NOW,
    );
    expect(covered.line).toBe("Not all clear · Fix: CI build since 3h, checked 4m ago");
    // Nothing checked yet is still not all clear.
    expect(doppelReceipt([view({ duties: [failing()] })], NOW).line).toMatch(/^Not all clear/);
    const two = doppelReceipt(
      [
        view({ ...checked, duties: [failing()] }),
        view({ ...checked, projectSlug: "q", duties: [failing({ id: "c2" })] }),
      ],
      NOW,
    );
    expect(two.line).toBe("Not all clear · 2 failures open");
    // A failure that is no longer live does not count.
    expect(
      doppelReceipt([view({ ...checked, duties: [failing({ state: "done" })] })], NOW).line,
    ).toMatch(/^All clear/);
  });

  // ── plan 60: the work kinds' own ⋯ entries ──────────────────────────
  const said = (dutyId: string): DoppelMessage => ({
    seq: 21,
    atMs: NOW,
    role: "doppel",
    text: "prod web logged 47 errors in the last hour (usually 2).",
    dutyId,
  });
  const menu = (d: DoppelDuty) =>
    doppelMessageActions(said(d.id), [], { project: "shop", duties: [d] }).map((a) => [
      a.id,
      a.label,
    ]);

  it("doppelMessageActions offers a work duty's actions after already_done and not_needed", () => {
    // An error a log target showed: no settle entries, it closes by itself.
    const operate = duty({
      id: "o1",
      kind: "operate",
      actions: ["investigate", "samples", "fix"],
      standing: true,
      target: "t1",
      sig: "TypeError@src/api/user.ts:88",
    });
    expect(menu(operate)).toEqual([
      ["reply", "Reply"],
      ["investigate", "Investigate"],
      ["samples", "Show examples"],
      ["fix", "Fix in a worktree"],
    ]);
    // Show examples needs the error it shows.
    expect(menu({ ...operate, sig: undefined }).map(([id]) => id)).not.toContain("samples");
    // An issue: its own entries, then Already done and Not needed, in the
    // backend's order.
    const respond = duty({
      id: "r1",
      kind: "respond",
      nextActor: "developer",
      actions: ["investigate", "fix", "schedule", "copy_reply", "done", "drop"],
    });
    expect(menu(respond).map(([, label]) => label)).toEqual([
      "Reply",
      "Investigate",
      "Fix in a worktree",
      "Schedule",
      "Copy draft reply",
      "Already done",
      "Not needed",
    ]);
    expect(menu(duty({ id: "m1", kind: "maintain", actions: ["hold"] }))).toContainEqual([
      "hold",
      "Hold",
    ]);
    // A tidy pass: one cleanup per proposal, each with its index.
    const tidy = duty({
      id: "t1",
      kind: "tidy",
      actions: ["cleanup", "delete_branches", "show_findings", "drop"],
      cleanups: ["Remove unused serde_yaml", "Delete 3 dead parse helpers"],
    });
    expect(menu(tidy)).toEqual([
      ["reply", "Reply"],
      ["cleanup", "Open a cleanup PR: Remove unused serde_yaml"],
      ["cleanup", "Open a cleanup PR: Delete 3 dead parse helpers"],
      ["delete_branches", "Delete merged branches"],
      ["show_findings", "Show findings"],
      ["not_needed", "Not needed"],
    ]);
    const cleanups = doppelMessageActions(said("t1"), [], { project: "shop", duties: [tidy] });
    expect(cleanups.filter((a) => a.id === "cleanup").map((a) => a.index)).toEqual([0, 1]);
    expect(
      menu(duty({ id: "e1", kind: "evolve", actions: ["explore", "drop"] })).map(([id]) => id),
    ).toEqual(["reply", "explore", "not_needed"]);
    // Settled: nothing but Reply.
    expect(menu({ ...respond, state: "done" })).toEqual([["reply", "Reply"]]);
  });

  it("an_open_operate_duty_keeps_the_receipt_from_all_clear", () => {
    const checked = { checkedAtMs: { logs: NOW - 60_000 } };
    const operate = duty({
      id: "o1",
      kind: "operate",
      title: "prod web: TypeError at src/api/user.ts:88",
      actions: ["investigate", "samples", "fix"],
      standing: true,
    });
    expect(doppelReceipt([view({ ...checked, duties: [operate] })], NOW).line).toBe(
      "Not all clear · prod web: TypeError at src/api/user.ts:88 since 3h, checked 4m ago",
    );
    expect(doppelStatusLine(view({ duties: [operate] }))).toBe(
      "prod web: TypeError at src/api/user.ts:88",
    );
    // Closed once the error is gone for long enough.
    expect(
      doppelReceipt([view({ ...checked, duties: [{ ...operate, state: "done" }] })], NOW).line,
    ).toMatch(/^All clear/);
  });

  it("statusLine names the one open failure", () => {
    expect(doppelStatusLine(view({ duties: [failing()] }))).toBe("CI build is failing on main");
    expect(doppelStatusLine(view({ items: [item()], duties: [failing()] }))).toBe(
      "CI build is failing on main",
    );
    expect(
      doppelStatusLine(view({ duties: [failing(), failing({ id: "c2", title: "Audit" })] })),
    ).toBe("2 failing");
    // A duty that is not a failure says nothing here.
    expect(doppelStatusLine(view({ duties: [duty()] }))).toBe("all quiet");
    // New things still lead.
    expect(doppelStatusLine(view({ unseen: 2, duties: [failing()] }))).toBe("2 new");
  });

  it("doppelArrivals toasts a duty message only when urgent", () => {
    const before = doppelSnapshot(view());
    const at = (seq: number, over: Partial<DoppelMessage>): DoppelMessage => ({
      seq,
      atMs: NOW,
      role: "doppel",
      text: "x",
      ...over,
    });
    const after = view({
      thread: [
        at(1, { role: "user", text: "how is it going?" }),
        at(2, { dutyId: "d1", text: "cargo test was not run on main." }),
        at(3, { dutyId: "d2", urgent: true, text: "The release is due in an hour." }),
        at(4, { dutyId: "d3", itemId: "ab12cd", text: "The fix is merged." }),
      ],
    });
    expect(doppelArrivals(before, after).messages.map((m) => m.seq)).toEqual([3]);
  });

  it("doppelMessageActions offers a duty's actions only", () => {
    const m: DoppelMessage = { seq: 5, atMs: NOW, role: "doppel", text: "x", dutyId: "d1" };
    const ids = (duties: DoppelDuty[]) =>
      doppelMessageActions(m, [], { project: "p", duties }).map((a) => `${a.id}:${a.label}`);
    expect(ids([duty()])).toEqual([
      "reply:Reply",
      "already_done:Already done",
      "not_needed:Not needed",
    ]);
    // A publish duty has none: its message is a question with buttons.
    expect(ids([duty({ kind: "publish", actions: [] })])).toEqual(["reply:Reply"]);
    // Settled, or gone: nothing to settle.
    expect(ids([duty({ state: "done", actions: [] })])).toEqual(["reply:Reply"]);
    expect(ids([])).toEqual(["reply:Reply"]);
    // Another message never gets a duty's actions.
    const other: DoppelMessage = { seq: 6, atMs: NOW, role: "doppel", text: "y" };
    expect(doppelMessageActions(other, [], { project: "p", duties: [duty()] })).toHaveLength(1);
    const done = doppelMessageActions(m, [], { project: "p", duties: [duty()] })[1]!;
    expect(done.duty?.id).toBe("d1");
  });

  it("doppelBriefingLines puts each result under its project", () => {
    const b = brief({
      duties: [
        {
          projectSlug: "p",
          id: "d1",
          kind: "verify",
          state: "done",
          title: "cargo test on main",
          result: "CI ran it and passed.",
          sinceMs: NOW - 5 * 3600_000,
          standing: false,
        },
        {
          projectSlug: "p",
          id: "c1",
          kind: "condition",
          state: "open",
          title: "CI build is failing on main",
          result: null,
          sinceMs: NOW - 2 * 3600_000,
          standing: true,
        },
        {
          projectSlug: "q",
          id: "d2",
          kind: "decision",
          state: "blocked",
          title: "Retry storm in the worker",
          result: "Fix it or close it?",
          sinceMs: NOW - 3600_000,
          standing: false,
        },
      ],
    });
    const lines = doppelBriefingLines(b);
    expect(lines.byProject).toEqual([
      {
        projectSlug: "p",
        lines: [
          "cargo test on main: CI ran it and passed.",
          "CI build is failing on main, since 2h",
        ],
      },
      { projectSlug: "q", lines: ["Retry storm in the worker: Fix it or close it?"] },
    ]);
    expect(lines.followed).toBe("1 settled · 1 waits on you · 1 still failing");
    expect(doppelBriefingQuiet(b)).toBe(false);
    expect(doppelBriefingQuiet(brief())).toBe(true);
    expect(doppelBriefingSummary(b)).toContain("1 settled · 1 waits on you · 1 still failing");
  });

  it("doppelBriefingLines says a project's failures in one sentence that names them", () => {
    const failing = (id: string, title: string, hours: number) => ({
      projectSlug: "p",
      id,
      kind: "condition" as const,
      state: "open" as const,
      title,
      result: null,
      sinceMs: NOW - hours * 3600_000,
      standing: true,
    });
    const b = brief({
      duties: [
        failing("a1", "high severity vulnerability in `tar`: node-tar parses paths (CVE-1)", 18),
        failing("a2", "critical severity vulnerability in `tar`: Denial of service (CVE-2)", 18),
        failing("a3", "High alert in ws (GHSA-37c9-w4hg-h9qr)", 18),
        failing("n1", "npm audit: 1 critical and 3 high severity vulnerabilities", 18),
        failing("w1", "workflow `Test` is failing on `main`", 18),
        failing("w2", "workflow `Dependabot Updates` is failing on `main`", 18),
      ],
    });
    expect(doppelBriefingLines(b).byProject).toEqual([
      {
        projectSlug: "p",
        lines: [
          "Still failing, since 18h: workflows `Test` and `Dependabot Updates` on `main`; " +
            "npm audit: 1 critical and 3 high severity vulnerabilities; " +
            "1 critical and 2 high security alerts in `tar` and `ws`.",
        ],
      },
    ]);
    // Every one still counts.
    expect(doppelBriefingLines(b).followed).toBe("6 still failing");
    // Failing for different lengths of time: the oldest is named. More
    // packages than fit are counted.
    const mixed = brief({
      duties: [
        failing("a1", "high severity vulnerability in `a`: x (CVE-1)", 30),
        failing("a2", "high severity vulnerability in `b`: x (CVE-2)", 2),
        failing("a3", "high severity vulnerability in `c`: x (CVE-3)", 2),
        failing("a4", "high severity vulnerability in `d`: x (CVE-4)", 2),
        failing("a5", "high severity vulnerability in `e`: x (CVE-5)", 2),
      ],
    });
    expect(doppelBriefingLines(mixed).byProject[0]!.lines).toEqual([
      "Still failing, the oldest since 1d: 5 high security alerts in `a`, `b`, `c` and 2 more packages.",
    ]);
  });

  it("doppelDutyLine shows a deferral and its retry time", () => {
    const at = new Date(NOW);
    at.setHours(16, 30, 0, 0);
    const today = at.getTime();
    const noon = new Date(NOW);
    noon.setHours(12, 0, 0, 0);
    const now = noon.getTime();
    // Its next try is an hour away, not a time worth saying.
    expect(doppelDutyLine(duty({ result: DOPPEL_BUDGET_WAIT, retryAtMs: today }), now)).toBe(
      "cargo test on main — waiting for the budget",
    );
    expect(doppelDutyLine(duty({ retryAtMs: today }), now)).toBe(
      "cargo test on main — doppel is following it · next try 16:30",
    );
    expect(doppelDutyLine(duty({ retryAtMs: now - 60_000 }), now)).toBe(
      "cargo test on main — doppel is following it",
    );
    const tomorrow = today + 86_400_000;
    expect(doppelDutyLine(duty({ nextActor: "developer", dueMs: tomorrow }), now)).toBe(
      "cargo test on main — waiting on you · due tomorrow 16:30",
    );
    expect(
      doppelDutyLine(duty({ nextActor: "developer", result: "No CI workflow runs it." }), now),
    ).toBe("cargo test on main — No CI workflow runs it.");
    expect(doppelDutyLine(duty({ nextActor: "agent" }), now)).toBe(
      "cargo test on main — an agent is on it",
    );
    expect(doppelDutyLine(duty({ nextActor: "outside" }), now)).toBe(
      "cargo test on main — waiting on CI",
    );
    expect(doppelDutyLine(duty({ kind: "fix", nextActor: "outside" }), now)).toBe(
      "cargo test on main — waiting on others",
    );
    expect(
      doppelDutyLine(failing({ createdAtMs: now - 3 * 3600_000, checkedAtMs: now - 240_000 }), now),
    ).toBe("CI build is failing on main — since 3h · checked 4m ago");
    expect(
      doppelDutyLine(duty({ state: "done", result: "You marked it done.", dueMs: tomorrow }), now),
    ).toBe("cargo test on main — You marked it done.");
  });

  it("doppelOwedGroups orders the groups", () => {
    const groups = doppelOwedGroups({
      owed: [
        duty({ id: "a", nextActor: "outside" }),
        duty({ id: "b", nextActor: "agent" }),
        duty({ id: "c", nextActor: "doppel" }),
        duty({ id: "d", nextActor: "developer" }),
      ],
      settled: [duty({ id: "e", state: "done" })],
    });
    expect(groups.map((g) => `${g.heading}:${g.duties.map((d) => d.id).join("")}`)).toEqual([
      "Waiting on you:d",
      "doppel is following:c",
      "An agent is on it:b",
      "Waiting on others:a",
      "Settled this week:e",
    ]);
    expect(doppelOwedGroups({ owed: [duty({ nextActor: "agent" })], settled: [] })).toHaveLength(1);
    expect(doppelOwedGroups({ owed: [], settled: [] })).toEqual([]);
  });

  it("doppelDutySettle sends the action and rejects with the reason", async () => {
    invoke.mockResolvedValueOnce(null);
    await doppelDutySettle("p", "d1", "drop");
    expect(invoke).toHaveBeenLastCalledWith("doppel_duty_settle", {
      projectSlug: "p",
      dutyId: "d1",
      how: "drop",
    });
    invoke.mockRejectedValueOnce("doppel no longer has that.");
    await expect(doppelDutySettle("p", "d1", "done")).rejects.toBe("doppel no longer has that.");
  });

  it("a push question is a question only while it is live, and its answer names only the duty", async () => {
    const held = duty({
      id: "p1",
      kind: "publish",
      state: "waiting",
      nextActor: "developer",
      actions: [],
    });
    expect(doppelPublishQuestion(held)).toBe(true);
    expect(doppelPublishQuestion({ ...held, state: "done" })).toBe(false);
    expect(doppelPublishQuestion({ ...held, state: "dropped" })).toBe(false);
    expect(doppelPublishQuestion(duty({ kind: "fix" }))).toBe(false);
    expect(doppelPublishQuestion(undefined)).toBe(false);
    // No menu entries: only Allow / Not this one settle it.
    const ask: DoppelMessage = {
      seq: 3,
      atMs: NOW,
      role: "doppel",
      text: 'The fix for "x" changes how CI runs (.github/workflows/ci.yml). Push commit 0123456 to `b` on r and open the pull request?',
      dutyId: "p1",
    };
    expect(
      doppelMessageActions(ask, [], { project: "p", duties: [held] }).map((a) => a.id),
    ).toEqual(["reply"]);
    invoke.mockResolvedValueOnce("Pushed 0123456; pull request #7.");
    expect(await answerDoppelPublish("p", "p1", true)).toBe("Pushed 0123456; pull request #7.");
    expect(invoke).toHaveBeenLastCalledWith("doppel_publish_answer", {
      projectSlug: "p",
      dutyId: "p1",
      allow: true,
    });
    invoke.mockRejectedValueOnce("This is already settled.");
    expect(await answerDoppelPublish("p", "p1", false)).toBe("This is already settled.");
  });
});

describe("the last 7 days (plan 20)", () => {
  /** Wednesday 2 Dec 2026, midnight UTC. */
  const WEDNESDAY = Date.UTC(2026, 11, 2);

  it("doppelWeekLine says cost, estimate, looks and what came of them", () => {
    const w = week({
      costMicros: 1_240_000,
      estimatedMicros: 300_000,
      looks: 61,
      emptyLooks: 48,
      cards: 4,
      acted: 2,
      turnedDown: 1,
      investigations: 1,
      fixesStarted: 1,
      prsMerged: 1,
    });
    expect(doppelWeekLine(w)).toBe(
      "Last 7 days: $1.24 (about $0.30 of it estimated) · 61 looks, 48 found nothing · " +
        "4 cards: 2 acted on, 1 turned down · 1 investigation · 1 fix started, 1 merged",
    );
    // Everything estimated, a run that could not be priced, plurals.
    expect(
      doppelWeekLine(
        week({
          costMicros: 500_000,
          estimatedMicros: 500_000,
          unpricedRuns: 2,
          looks: 1,
          cards: 2,
          wrong: 1,
          investigations: 2,
          fixesStarted: 2,
        }),
      ),
    ).toBe(
      "Last 7 days: $0.50 (estimated, 2 runs not priced) · 1 look · 2 cards: 1 marked wrong · " +
        "2 investigations · 2 fixes started",
    );
  });

  it("doppelWeekLine leaves out parts that are zero but keeps looks", () => {
    expect(doppelWeekLine(week({ costMicros: 20_000, investigations: 1 }))).toBe(
      "Last 7 days: $0.02 · 0 looks · 1 investigation",
    );
    // How cards were taken without a card added in those days; a merge alone.
    expect(doppelWeekLine(week({ costMicros: 10_000, looks: 3, acted: 1, prsMerged: 1 }))).toBe(
      "Last 7 days: $0.01 · 3 looks · 1 acted on · 1 fix merged",
    );
  });

  it("doppelWeekLine says Since <day> when fewer than 7 days are known", () => {
    expect(
      doppelWeekLine(week({ sinceMs: WEDNESDAY, days: 3, costMicros: 90_000, looks: 5 })),
    ).toBe("Since Wednesday: $0.09 · 5 looks");
    expect(
      doppelWeekLine(week({ sinceMs: WEDNESDAY, days: 1, costMicros: 90_000, looks: 5 })),
    ).toBe("Today: $0.09 · 5 looks");
  });

  it("doppelWeekLine says cost not reported when nothing was priced", () => {
    expect(doppelWeekLine(week({ unpricedRuns: 4, looks: 4, emptyLooks: 4 }))).toBe(
      "Last 7 days: cost not reported · 4 looks, 4 found nothing",
    );
  });

  it("doppelWeekLine says nothing ran", () => {
    expect(doppelWeekLine(week())).toBe("Nothing ran in the last 7 days.");
    // A tally that knows no day: nothing ran, whatever else is counted.
    expect(doppelWeekLine(week({ days: 0, acted: 2 }))).toBe("Nothing ran in the last 7 days.");
    expect(doppelWeekTotalLine(week({ days: 0 }))).toBe("Nothing ran in the last 7 days.");
  });

  it("doppelWeekTotalLine says what all projects cost and how their cards were taken", () => {
    expect(
      doppelWeekTotalLine(week({ costMicros: 3_100_000, looks: 90, cards: 9, acted: 5 })),
    ).toBe("Last 7 days, all projects: $3.10 · 9 cards: 5 acted on");
    expect(
      doppelWeekTotalLine(week({ sinceMs: WEDNESDAY, days: 2, unpricedRuns: 1, looks: 1 })),
    ).toBe("Since Wednesday, all projects: cost not reported");
  });

  it("fetchDoppelWeek asks for one project or all, and is null when it cannot be read", async () => {
    invoke.mockImplementation(async () => week({ looks: 2 }));
    expect((await fetchDoppelWeek("p"))?.looks).toBe(2);
    expect(invoke).toHaveBeenLastCalledWith("doppel_week", { projectSlug: "p" });
    await fetchDoppelWeek(null);
    expect(invoke).toHaveBeenLastCalledWith("doppel_week", { projectSlug: null });
    invoke.mockRejectedValueOnce("no service");
    expect(await fetchDoppelWeek("p")).toBeNull();
  });
});
