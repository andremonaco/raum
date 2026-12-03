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
  openDoppelGlance,
  openDoppelInbox,
  setDoppelPresence,
  type DoppelSource,
  doppelBannerProject,
  doppelConsentRequests,
  doppelIgnoredLabel,
  openDoppelForProject,
  setDoppelSourceConsent,
  setDoppelSourceMuted,
  type DoppelActivity,
  doppelActivities,
  doppelActivity,
  doppelActivityMood,
  doppelDispatchLine,
  doppelDispatches,
  doppelElapsed,
  type DoppelFact,
  doppelFactGroups,
  doppelGettingToKnow,
  doppelHydrationLine,
  doppelView,
  refreshDoppel,
  type DoppelProjectConfig,
  type DoppelSettings,
} from "./doppel";
import { setActiveProjectSlug } from "../stores/projectStore";
import {
  NOW,
  doppelActivityFixture as activity,
  doppelHydrationFixture as hydration,
  doppelItem as item,
  doppelViewFixture as view,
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
    // Doppel's mark; the worktree lists follow the backend's own event.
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
    expect(await sendToDoppel("p", "hi")).toBe("daily_cap");
    expect(invoke).toHaveBeenLastCalledWith("doppel_send", { projectSlug: "p", text: "hi" });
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
    // Doppel being busy must not hide that it has something for you.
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
    expect(busy(activity("reflecting"))).toBe("thinking over how its reports landed…");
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

describe("what Doppel is doing", () => {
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
    // Said on a line of its own, the status line leaves it out — but only
    // when it is the active project's, which is the one the line is about.
    expect(doppelOverview([alsoHere], "a", { activityApart: true }).line).toBe("all quiet");
    expect(doppelOverview([here, there], "a", { activityApart: true }).line).toBe("checking…");
  });

  it("lists what it set going: sessions it started and investigations under way", () => {
    const v = view({
      items: [
        item({
          id: "work11",
          title: "Working",
          status: "claimed",
          claimedBy: "s1",
          dispatched: true,
          dispatchedAtMs: NOW - 1000,
          fixBranch: "doppel/work",
          dispatchAuto: true,
        }),
        item({
          id: "land11",
          title: "Landed",
          status: "landed",
          claimedBy: "s2",
          dispatched: true,
          dispatchedAtMs: NOW - 9000,
        }),
        item({ id: "mine11", title: "Mine", status: "claimed", claimedBy: "s3" }),
        item({ id: "open11", title: "Being investigated" }),
      ],
      closed: [
        item({
          id: "pr1111",
          title: "Opened a PR",
          status: "done",
          claimedBy: "s4",
          dispatched: true,
          dispatchedAtMs: NOW - 5000,
          pr: { number: 7, url: "https://x/7", state: "open", checks: "green" },
        }),
        item({
          id: "merged",
          status: "done",
          claimedBy: "s5",
          dispatched: true,
          pr: { number: 8, url: "https://x/8", state: "merged", checks: "green" },
        }),
      ],
      activity: [
        activity("researching", { itemId: "open11", auto: true, startedAtMs: NOW - 2000 }),
        activity("ideas", { startedAtMs: NOW - 500 }),
        activity("looking"),
      ],
    });
    const list = doppelDispatches(v);
    // Running first (newest first), then what waits on a result.
    expect(list.map((d) => d.item?.id ?? d.activity?.kind)).toEqual([
      "ideas",
      "work11",
      "open11",
      "pr1111",
      "land11",
    ]);
    expect(list.map((d) => d.auto)).toEqual([false, true, true, false, false]);
    expect(list.map(doppelDispatchLine)).toEqual([
      { title: "Ideas for this project", where: "investigating", state: null },
      { title: "Working", where: "doppel/work", state: "working" },
      { title: "Being investigated", where: "investigating", state: null },
      { title: "Opened a PR", where: null, state: "PR #7" },
      { title: "Landed", where: null, state: "finished — checking the result" },
    ]);
    // An older backend's investigations are listed too.
    expect(doppelDispatches(view({ researching: [""] }))).toEqual([
      {
        kind: "research",
        activity: { kind: "ideas", auto: false, startedAtMs: 0 },
        item: undefined,
        auto: false,
        startedAtMs: 0,
      },
    ]);
  });
});

describe("one Doppel for every project", () => {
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

  it("finds new cards and Doppel's answers since the last look, not restored ones", () => {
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

describe("getting to know the project", () => {
  const line = (h: ReturnType<typeof hydration> | undefined) =>
    doppelHydrationLine({ hydration: h }, NOW);

  it("says in one sentence where it is, for every state", () => {
    expect(line(hydration("pending"))).toBe("It has not studied this project yet.");
    expect(line(hydration("waiting", { reason: "the plan is nearly used." }))).toBe(
      "Waiting to study this project — the plan is nearly used.",
    );
    expect(line(hydration("waiting"))).toBe("Waiting to study this project.");
    expect(line(hydration("running", { phase: "docs" }))).toBe(
      "Studying this project — reading its docs…",
    );
    expect(line(hydration("running", { phase: "chats" }))).toBe(
      "Studying this project — reading its chats…",
    );
    expect(line(hydration("running", { phase: "infra" }))).toBe(
      "Studying this project — looking at where it runs…",
    );
    expect(line(hydration("running"))).toBe("Studying this project…");
    expect(
      line(
        hydration("done", {
          startedAtMs: NOW - 3 * 3_600_000,
          finishedAtMs: NOW - 2 * 3_600_000,
          sessionsRead: 31,
          docsRead: 4,
        }),
      ),
    ).toBe("Studied 2h ago · 31 chats · 4 docs");
    expect(line(hydration("failed", { reason: "no harness is installed" }))).toBe(
      "Could not study this project — no harness is installed. It will try again.",
    );
    expect(line(hydration("failed"))).toBe("Could not study this project. It will try again.");
  });

  it("says when it last studied, how much it read, and what it could not", () => {
    expect(
      line(hydration("done", { finishedAtMs: NOW - 20_000, sessionsRead: 1, docsRead: 1 })),
    ).toBe("Studied just now · 1 chat · 1 doc");
    expect(
      line(
        hydration("done", {
          finishedAtMs: NOW - 3 * 86_400_000,
          sessionsRead: 0,
          docsRead: 2,
          reason: "OpenCode sessions could not be read",
        }),
      ),
    ).toBe("Studied 3d ago · 0 chats · 2 docs · OpenCode sessions could not be read");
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

  it("opens on the glance from the face, on the inbox from everywhere else", () => {
    openDoppelGlance();
    expect(doppelInbox()).toEqual({
      open: true,
      mode: "glance",
      focusComposer: false,
      scope: "project",
    });
    openDoppelInbox({ focusComposer: true });
    expect(doppelInbox()).toMatchObject({ open: true, mode: "inbox", focusComposer: true });
    closeDoppelInbox();
    expect(doppelInbox().open).toBe(false);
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
  checked: ["pull_requests", "ci", "issues"],
  blind: [],
  ...over,
});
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
        // A Dependabot bump Doppel merged itself.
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
    expect(doppelBriefingLines(dismissedOnly).quiet).toBe("Nothing needed you.");
  });

  it("leads with what it handled, then what needs you, what it checked and what it cost", () => {
    const b = brief({
      handled: [briefItem({ id: "h1", title: "Bump tauri", status: "done" })],
      merged: [{ projectSlug: "p", number: 413, url: "https://x/413", title: "Bump serde" }],
      raised: [briefItem(), briefItem({ id: "r2", status: "claimed" })],
      blind: ["audit", "ci"],
      checked: ["pull_requests", "ci", "issues"],
    });
    expect(doppelBriefingLines(b)).toEqual({
      away: "3h",
      handled: "Handled 2",
      needs: "1 new needs you",
      // A watch it could not read is not counted as checked.
      checked: "Checked pull requests and issues",
      blind: "Could not see CI and audits",
      cost: "14 looks · $0.03",
      quiet: null,
    });
    expect(doppelBriefingSummary(b)).toBe("While you were away (3h): handled 2 · 1 new needs you");
    expect(doppelBriefingReaction(b)).toBe("cheer");
  });

  it("says in one quiet line when nothing needed you", () => {
    const b = brief({ costMicros: 0, looks: 1 });
    const lines = doppelBriefingLines(b);
    expect(lines.quiet).toBe("Nothing needed you.");
    expect(lines.cost).toBe("1 look");
    expect(doppelBriefingSummary(b)).toBe("While you were away (3h): nothing needed you");
    expect(doppelBriefingReaction(b)).toBeNull();
    expect(doppelBriefingReaction(brief({ raised: [briefItem()] }))).toBe("perk");
    expect(doppelBriefingLines(brief({ costMicros: 2_000 })).cost).toBe("14 looks · $<0.01");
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

  it("labels the settings the repository could not override", () => {
    expect(doppelIgnoredLabel("research")).toBe("investigate more freely");
    expect(doppelIgnoredLabel("claude-code")).toBe("choose the Claude Code model");
    expect(doppelIgnoredLabel("watches.lint")).toContain("add the watch “lint”");
    expect(doppelIgnoredLabel("routines.weekly")).toContain("add the routine “weekly”");
    expect(doppelIgnoredLabel("something_new")).toBe("something new");
  });

  it("answers consent and mutes through the backend, and says why when it cannot", async () => {
    expect(await setDoppelSourceConsent("p", source(), true)).toBeNull();
    expect(invoke).toHaveBeenCalledWith("doppel_source_consent", {
      projectSlug: "p",
      id: "custom.migrations",
      consentHash: "migrations-definition",
      allow: true,
    });
    expect(await setDoppelSourceMuted("p", "routine.weekly", true)).toBeNull();
    expect(invoke).toHaveBeenCalledWith("doppel_source_set_muted", {
      projectSlug: "p",
      id: "routine.weekly",
      muted: true,
    });
    invoke.mockImplementation(async () => {
      throw "project.toml does not parse, so it was left alone";
    });
    expect(await setDoppelSourceMuted("p", "x", false)).toBe(
      "project.toml does not parse, so it was left alone",
    );
  });
});

describe("Doppel's OS banners", () => {
  it("name a project, and a click opens that project's inbox", () => {
    expect(doppelBannerProject("doppel:alpha")).toBe("alpha");
    expect(doppelBannerProject("doppel:")).toBeNull();
    expect(doppelBannerProject("raum-codex-1")).toBeNull();
    setActiveProjectSlug("alpha");
    openDoppelForProject("alpha");
    expect(doppelInbox()).toMatchObject({ open: true, mode: "inbox", scope: "project" });
    // Another project's banner shows every project rather than switching.
    openDoppelForProject("beta");
    expect(doppelInbox()).toMatchObject({ open: true, mode: "inbox", scope: "all" });
  });
});
