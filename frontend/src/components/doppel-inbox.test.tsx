/**
 * Doppel's inbox and its contract with the ledger and thread: that it is laid
 * out so nothing is hidden or pushed away, what a card and a request look
 * like and what their actions do, that writing to it reaches the backend,
 * and that Setup changes exactly what it says.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createSignal } from "solid-js";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const openUrl = vi.fn(async (..._args: unknown[]) => undefined);
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (...a: unknown[]) => openUrl(...a) }));

import { DoppelPanel } from "./doppel-inbox";
import {
  __resetDoppelForTests,
  __setDoppelViewForTests,
  doppelDraft,
  setDoppelBriefing,
  setDoppelDraft,
} from "../lib/doppel";
import {
  doppelActivityFixture as activity,
  doppelHydrationFixture as hydration,
  doppelItem as item,
  doppelViewFixture as view,
} from "../lib/doppel.testkit";
import type { DoppelProjectConfig, DoppelSource } from "../lib/doppel";
import type { ProjectListItem } from "../stores/projectStore";

const PROJECT: ProjectListItem = {
  slug: "p",
  name: "Project",
  color: "#888",
  sigil: "α",
  rootPath: "/repo",
  inRepoSettings: false,
  hasRaumToml: false,
  hidden: false,
};
const OTHER: ProjectListItem = { ...PROJECT, slug: "q", name: "Other" };

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const panel = (v = view(), extra: Partial<Parameters<typeof DoppelPanel>[0]> = {}) =>
  render(() => <DoppelPanel view={v} project={PROJECT} {...extra} />);
const probe = (over: object = {}) => ({
  id: "p1p1p1",
  command: "fly status -a raum-web",
  purpose: "app health",
  status: "proposed" as const,
  createdAtMs: 1,
  lastRunMs: 0,
  lastOutput: "",
  ...over,
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  openUrl.mockClear();
  setDoppelDraft("p", "");
  vi.unstubAllGlobals();
});

/** A controllable IntersectionObserver: nothing is on screen until a test
 *  says so with `reveal`. (Other observers — the scrollbars' — share it.) */
function fakeIntersection(): { reveal: (el: Element, ratio?: number) => void } {
  const watchers = new Map<Element, IntersectionObserverCallback>();
  class FakeObserver {
    constructor(private cb: IntersectionObserverCallback) {}
    observe(el: Element) {
      watchers.set(el, this.cb);
    }
    unobserve() {}
    disconnect() {}
    takeRecords() {
      return [];
    }
  }
  vi.stubGlobal("IntersectionObserver", FakeObserver);
  return {
    reveal: (el, ratio = 1) =>
      watchers.get(el)?.(
        [
          {
            target: el,
            isIntersecting: ratio > 0,
            intersectionRatio: ratio,
            intersectionRect: { height: ratio * 30 } as DOMRectReadOnly,
          } as IntersectionObserverEntry,
        ],
        {} as IntersectionObserver,
      ),
  };
}

describe("<DoppelPanel> inbox", () => {
  it("marks the project seen when it opens (everything rendered counts without an observer)", async () => {
    panel(view({ unseen: 1, items: [item()] }));
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "p", itemIds: ["ab12cd"] }]),
    );
  });

  it("marks nothing seen until a card was actually on screen", async () => {
    const io = fakeIntersection();
    panel(
      view({
        unseen: 2,
        items: [item({ id: "aaaaaa", title: "Top" }), item({ id: "bbbbbb", title: "Below" })],
        thread: [{ seq: 1, atMs: 1, role: "doppel", text: "hello" }],
      }),
    );
    const [top, below] = screen.getAllByTestId("doppel-item");
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(0);
    // A message on screen is not a card: the cards may all be below the fold.
    io.reveal(screen.getByTestId("doppel-message"));
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(0);
    // Barely peeking in does not count either.
    io.reveal(below!, 0.1);
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(0);
    io.reveal(top!);
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "p", itemIds: ["aaaaaa"] }]),
    );
  });

  it("marks a project without cards seen once its messages were shown", async () => {
    const io = fakeIntersection();
    panel(view({ unseen: 1, thread: [{ seq: 1, atMs: 1, role: "doppel", text: "hello" }] }));
    io.reveal(screen.getByTestId("doppel-message"));
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "p", itemIds: [] }]),
    );
  });

  it("explains itself on first contact, with the way out next to it", async () => {
    panel();
    const intro = screen.getByTestId("doppel-intro");
    expect(intro.textContent).toContain("Doppel is on.");
    expect(intro.textContent).toContain("preview");
    expect(screen.getByTestId("doppel-preview").textContent).toBe("Preview");
    expect(intro.textContent).toContain("which commands they");
    expect(intro.textContent).toContain("online");
    await fireEvent.click(within(intro).getByText("Turn it off"));
    expect(called("doppel_set_enabled")).toEqual([{ enabled: false }]);
    await fireEvent.click(within(intro).getByText("Got it"));
    expect(screen.queryByTestId("doppel-intro")).toBeNull();
    // Read once, gone for good — also after it has run many times.
    cleanup();
    panel();
    expect(screen.queryByTestId("doppel-intro")).toBeNull();
  });

  it("says so when the intro's way out could not be taken", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_set_enabled") throw "config.toml could not be parsed";
      return null;
    });
    panel();
    await fireEvent.click(within(screen.getByTestId("doppel-intro")).getByText("Turn it off"));
    expect((await screen.findByTestId("doppel-intro-error")).textContent).toContain(
      "config.toml could not be parsed",
    );
  });

  it("keeps the intro until it is read, even after Doppel has already run", () => {
    panel(
      view({
        thread: [{ seq: 1, atMs: 1, role: "doppel", text: "hello" }],
        runsToday: 4,
      }),
    );
    expect(screen.getByTestId("doppel-intro")).toBeTruthy();
  });

  it("says what an empty inbox covers, and what it could not see", () => {
    const ago = (mins: number) => Date.now() - mins * 60_000;
    panel(
      view({
        checkedAtMs: {
          pull_requests: ago(4),
          ci: ago(12),
          issues: ago(30),
          security_alerts: ago(2),
        },
        blind: {
          security_alerts: "GitHub did not answer",
          deployments: "GitHub did not answer",
          audit: "cargo audit is not installed",
        },
      }),
    );
    // A watch it could not read is not counted as checked, however recent.
    expect(screen.getByTestId("doppel-receipt").textContent).toBe(
      "All clear · checked pull requests, CI and issues 4m ago",
    );
    expect(screen.getByTestId("doppel-blind").textContent).toBe(
      "Could not see: security alerts and deployments (GitHub did not answer); audits (cargo audit is not installed)",
    );
    cleanup();
    panel(view({ blind: { ci: "gh is not signed in" } }));
    expect(screen.getByTestId("doppel-receipt").textContent).toBe("Nothing checked yet");
    expect(screen.getByTestId("doppel-blind").textContent).toBe(
      "Could not see: CI (gh is not signed in)",
    );
  });

  it("shows where a fix went: its pull request, with failing checks the only colour", async () => {
    const pr = { number: 412, url: "https://github.com/o/r/pull/412" };
    panel(
      view({
        items: [
          item({ id: "aaaaaa", status: "claimed", pr: { ...pr, state: "open", checks: "red" } }),
          item({ id: "bbbbbb", status: "landed", pr: { ...pr, state: "open", checks: "green" } }),
          item({ id: "cccccc", status: "landed", pr: { ...pr, state: "merged", checks: "green" } }),
        ],
        closed: [
          item({ id: "dddddd", status: "done", pr: { ...pr, state: "merged", checks: "green" } }),
        ],
      }),
    );
    const lines = screen.getAllByTestId("doppel-pr");
    expect(lines.map((l) => l.textContent)).toEqual([
      "PR #412 · checks failing",
      "PR #412 · checks passing",
      "PR #412 · merged",
    ]);
    expect(lines[0]!.querySelector(".text-destructive")!.textContent).toBe("checks failing");
    expect(lines[1]!.querySelector(".text-destructive")).toBeNull();
    await fireEvent.click(within(lines[0]!).getByText("PR #412"));
    expect(openUrl).toHaveBeenCalledWith("https://github.com/o/r/pull/412");
    await fireEvent.click(screen.getByText(/Recently closed/));
    expect(screen.getByTestId("doppel-closed-item").textContent).toContain(
      "Handled · PR #412 merged",
    );
  });

  it("leads with what a look asked a stronger agent for, and says so", () => {
    panel(
      view({
        items: [
          item({ id: "aaaaaa", title: "Wants a fix", kind: "next", recommended: "fix" }),
          item({ id: "bbbbbb", title: "Wants a look", recommended: "research" }),
        ],
      }),
    );
    const cards = screen.getAllByTestId("doppel-item");
    const primary = (card: HTMLElement) => card.querySelector('[data-primary="true"]')!.textContent;
    expect(within(cards[0]!).getByTestId("doppel-recommends").textContent).toBe(
      "Doppel recommends fixing this",
    );
    expect(primary(cards[0]!)).toBe("Fix in a worktree · new worktree · opens PR");
    expect(within(cards[1]!).getByTestId("doppel-recommends").textContent).toBe(
      "Doppel recommends investigating this",
    );
    expect(primary(cards[1]!)).toBe("Investigate · read-only");
    // Switched off since: no recommendation, the card falls back.
    cleanup();
    panel(
      view({
        items: [item({ recommended: "fix" })],
        settings: { ...view().settings, fix: "off" },
      }),
    );
    expect(screen.queryByTestId("doppel-recommends")).toBeNull();
    expect(
      screen.getByTestId("doppel-actions").querySelector('[data-primary="true"]')!.textContent,
    ).toBe("Start a session here · opens a pane");
  });

  it("shows the exact prompt the fix agent will be told, fetched when the fold opens", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_fix_prompt"
        ? "Fix the retry backoff.\nRun the checks, then open a pull request.\n(doppel:ab12cd)"
        : null,
    );
    panel(view({ items: [item()] }));
    const fold = screen.getByTestId("doppel-prompt");
    const toggle = within(fold).getByText("What the agent will be told");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(fold.querySelector("pre")).toBeNull();
    // Nothing is fetched until it is asked for.
    expect(called("doppel_fix_prompt")).toHaveLength(0);
    await fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(called("doppel_fix_prompt")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
    await waitFor(() =>
      expect(fold.querySelector("pre")!.textContent).toBe(
        "Fix the retry backoff.\nRun the checks, then open a pull request.\n(doppel:ab12cd)",
      ),
    );
    expect(fold.textContent).toContain("When you choose Fix in a worktree:");
    const block = fold.querySelector("pre")!;
    expect(block.className).toContain("max-h-32");
    expect(block.className).toContain("overflow-auto");
    // Folding and unfolding fetches it again: the prompt may have changed.
    await fireEvent.click(toggle);
    await fireEvent.click(toggle);
    expect(called("doppel_fix_prompt")).toHaveLength(2);
  });

  it("says when the prompt could not be loaded", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_prompt") throw "item is not open";
      return null;
    });
    panel(view({ items: [item()] }));
    await fireEvent.click(screen.getByText("What the agent will be told"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-prompt-error").textContent).toBe(
        "Could not load it: item is not open",
      ),
    );
  });

  it("shows what a started session is told when no fix is on offer", async () => {
    panel(view({ items: [item()], settings: { ...view().settings, fix: "off" } }));
    await fireEvent.click(screen.getByText("What the agent will be told"));
    const fold = screen.getByTestId("doppel-prompt");
    expect(fold.textContent).toContain("When you start a session here:");
    expect(fold.querySelector("pre")!.textContent).toContain("(doppel:ab12cd)");
    expect(called("doppel_fix_prompt")).toHaveLength(0);
  });

  it("says a fix raised from outside text is never started on its own", () => {
    panel(
      view({
        items: [
          item({ id: "aaaaaa", title: "From an issue", research: "Yes.", outsideInput: true }),
          item({ id: "bbbbbb", title: "Also outside", kind: "next", outsideInput: true }),
        ],
      }),
    );
    // The plan-stage card comes first; on it the fix is a secondary action.
    const [secondaryFix, primaryFix] = screen.getAllByText("Fix in a worktree");
    expect(primaryFix!.textContent).toBe(
      "Fix in a worktree · new worktree · opens PR · never started automatically",
    );
    expect(primaryFix!.getAttribute("title")).toContain(
      "Never started automatically: this came from text written outside the project.",
    );
    expect(secondaryFix!.textContent).toBe("Fix in a worktree · never started automatically");
  });

  it("shows the empty state and the transparency footer", () => {
    panel();
    expect(screen.getByTestId("doppel-empty").textContent).toBe(
      "Nothing yet — first check after the next heartbeat",
    );
    expect(screen.getByTestId("doppel-footer").textContent).toContain("claude-haiku-5-5");
  });

  it("says it is getting to know the project while it studies it, or why it waits", () => {
    const knowing = (h: ReturnType<typeof hydration>, over: Parameters<typeof view>[0] = {}) =>
      view({ knowledge: { facts: [], probes: [], lastStudyMs: 0, hydration: h }, ...over });
    panel(knowing(hydration("running", { phase: "docs" })));
    const line = screen.getByTestId("doppel-getting-to-know");
    expect(line.textContent).toBe("Getting to know this project — reading its docs…");
    expect(line.getAttribute("data-state")).toBe("running");
    // What an empty inbox covers is still said under it.
    expect(screen.getByTestId("doppel-receipt").textContent).toBe(
      "Nothing yet — first check after the next heartbeat",
    );
    cleanup();
    panel(knowing(hydration("waiting", { reason: "the plan is nearly used" })));
    expect(screen.getByTestId("doppel-getting-to-know").textContent).toBe(
      "Waiting to get to know this project — the plan is nearly used.",
    );
    cleanup();
    panel(
      knowing(hydration("pending"), {
        running: true,
        activity: [activity("studying", { detail: "reading 31 chats" })],
      }),
    );
    expect(screen.getByTestId("doppel-getting-to-know").textContent).toBe(
      "Getting to know this project — reading 31 chats…",
    );
    cleanup();
    panel(knowing(hydration("done", { finishedAtMs: Date.now(), sessionsRead: 3 })));
    expect(screen.queryByTestId("doppel-getting-to-know")).toBeNull();
  });

  it("labels cards by state and offers actions only on open ones", () => {
    panel(
      view({
        researching: ["dddddd"],
        items: [
          item({ id: "aaaaaa", title: "Open one" }),
          item({ id: "bbbbbb", title: "Claimed one", status: "claimed", claimedHarness: "codex" }),
          item({ id: "cccccc", title: "Landed one", status: "landed" }),
          item({ id: "dddddd", title: "Researched one", kind: "risk" }),
        ],
      }),
    );
    const cards = screen.getAllByTestId("doppel-item");
    expect(cards.map((c) => c.dataset.status)).toEqual(["open", "claimed", "landed", "open"]);
    expect(cards[0]!.textContent).toContain("build · loose end");
    expect(cards[1]!.textContent).toContain("Codex is working on it");
    expect(cards[2]!.textContent).toContain("session finished — checking the result");
    expect(cards[3]!.textContent).toContain("being investigated");
    expect(screen.getAllByTestId("doppel-actions")).toHaveLength(2);
  });

  it("recommends one action, with its cost on the button, and keeps the others quiet", () => {
    panel(view({ items: [item()], strongRunsToday: 2 }));
    const actions = screen.getByTestId("doppel-actions");
    const labels = [...actions.querySelectorAll("button")].map((b) => b.textContent);
    expect(labels).toEqual([
      "Start a session here · opens a pane",
      "Investigate",
      "Fix in a worktree",
    ]);
    expect(actions.querySelectorAll('[data-primary="true"]')).toHaveLength(1);
    expect(within(actions).getByText("Investigate").getAttribute("title")).toContain(
      "2 of 6 used today",
    );
    expect(within(actions).getByText("Fix in a worktree").getAttribute("title")).toContain(
      "pull request",
    );
  });

  it("picks the recommendation from what is known about the card", () => {
    const primary = () =>
      screen
        .getAllByTestId("doppel-actions")
        .map((a) => a.querySelector('[data-primary="true"]')?.textContent);
    panel(
      view({
        items: [
          item({ id: "aaaaaa", title: "Researched", research: "It is reachable." }),
          item({ id: "bbbbbb", title: "A risk", kind: "risk" }),
          item({ id: "cccccc", title: "A next step", kind: "next" }),
        ],
      }),
    );
    expect(primary()).toEqual([
      "Start a session here · opens a pane",
      "Fix in a worktree · new worktree · opens PR",
      "Investigate · read-only",
    ]);
  });

  it("starts a session in place with the claim marker", async () => {
    panel(view({ items: [item()] }));
    const spawned: { initialPrompt?: string; worktreeId?: string }[] = [];
    const onSpawn = (ev: Event) => spawned.push((ev as CustomEvent).detail);
    window.addEventListener("raum:spawn-requested", onSpawn);
    await fireEvent.click(screen.getByText("Start a session here"));
    window.removeEventListener("raum:spawn-requested", onSpawn);
    expect(spawned[0]).toMatchObject({ kind: "claude-code", worktreeId: "/repo" });
    expect(spawned[0]!.initialPrompt).toContain("(doppel:ab12cd)");
    await waitFor(() => expect(called("doppel_item_started")).toHaveLength(1));
  });

  it("cannot start the same fix twice, and says why one failed", async () => {
    let fail: (e: unknown) => void = () => {};
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix") return new Promise((_, reject) => (fail = reject));
      return null;
    });
    panel(view({ items: [item()] }));
    const fix = screen.getByText("Fix in a worktree") as HTMLButtonElement;
    const start = screen.getByText("Start a session here").closest("button")!;
    await fireEvent.click(fix);
    expect(fix.disabled).toBe(true);
    expect(fix.textContent).toBe("Starting…");
    // The card's other way to start work waits too.
    expect(start.disabled).toBe(true);
    expect(screen.getByTestId("doppel-hint").textContent).toContain("Creating a worktree");
    await fireEvent.click(fix);
    expect(called("doppel_fix")).toHaveLength(1);

    fail("branch already exists");
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("branch already exists"),
    );
    // The backend reports a failed dispatch in the thread itself.
    expect(called("doppel_dispatch_failed")).toHaveLength(0);
    expect(fix.disabled).toBe(false);
    expect(start.disabled).toBe(false);
  });

  it("starts a fix in the background through the backend and says where to find it", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix") {
        return { sessionId: "raum-codex-9-9", worktreePath: "/wt", branch: "doppel/x" };
      }
      return null;
    });
    const spawned: unknown[] = [];
    const onSpawn = (ev: Event) => spawned.push((ev as CustomEvent).detail);
    window.addEventListener("raum:spawn-requested", onSpawn);
    panel(view({ items: [item()] }));
    await fireEvent.click(screen.getByText("Fix in a worktree"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("Started in the background"),
    );
    window.removeEventListener("raum:spawn-requested", onSpawn);
    expect(spawned).toHaveLength(0);
    expect(called("doppel_fix")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
    expect(called("doppel_item_started")).toHaveLength(0);
  });

  it("offers to bring a background session forward, and says when it is gone", async () => {
    panel(
      view({
        items: [
          item({ status: "claimed", claimedBy: "raum-codex-9-9", claimedHarness: "codex" }),
          item({ id: "bbbbbb", title: "Unbound", status: "claimed" }),
        ],
      }),
    );
    // Only a card that knows its session can show it.
    const show = screen.getAllByText("Show the session");
    expect(show).toHaveLength(1);
    await fireEvent.click(show[0]!);
    expect(screen.getByTestId("doppel-hint").textContent).toContain(
      "That session is no longer running.",
    );
  });

  it("expands a card to why, evidence with a working link, and the report", async () => {
    panel(
      view({
        items: [
          item({
            evidence: ["src/retry.rs:40", "https://example.com/changelog (0.6 adds retries)"],
            research: "Reachable via src/merge.ts:8.",
          }),
        ],
      }),
    );
    expect(screen.queryByText("src/retry.rs:40")).toBeNull();
    await fireEvent.click(screen.getByText("Cover the retry path with a test"));
    expect(screen.getByText("The agent said it did not run the e2e suite.")).toBeTruthy();
    expect(screen.getByText("src/retry.rs:40").tagName).toBe("LI");
    expect(screen.getByTestId("doppel-research").textContent).toBe("Reachable via src/merge.ts:8.");
    await fireEvent.click(screen.getByText("https://example.com/changelog (0.6 adds retries)"));
    expect(openUrl).toHaveBeenCalledWith("https://example.com/changelog");
  });

  it("asks for an investigation and hides escalations that are switched off", async () => {
    panel(view({ items: [item()] }));
    await fireEvent.click(screen.getByText("Investigate"));
    expect(called("doppel_research")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
    cleanup();
    panel(
      view({
        items: [item()],
        settings: { ...view().settings, research: "off", fix: "off" },
      }),
    );
    expect(screen.queryByText("Investigate")).toBeNull();
    expect(screen.queryByText("Fix in a worktree")).toBeNull();
    expect(screen.getByText("Start a session here")).toBeTruthy();
    // A risk whose investigation is switched off recommends what is left.
    cleanup();
    panel(
      view({
        items: [item({ kind: "risk" })],
        settings: { ...view().settings, research: "off" },
      }),
    );
    expect(
      screen.getByTestId("doppel-actions").querySelector('[data-primary="true"]')!.textContent,
    ).toBe("Start a session here · opens a pane");
  });

  it("shows a health check Doppel wants to run as a request, with what allowing means", async () => {
    panel(
      view({
        knowledge: {
          lastStudyMs: 5,
          facts: [],
          probes: [probe(), probe({ id: "p2", status: "allowed" })],
        },
      }),
    );
    const requests = screen.getAllByTestId("doppel-request");
    expect(requests).toHaveLength(1);
    expect(requests[0]!.textContent).toContain("fly status -a raum-web");
    expect(requests[0]!.textContent).toContain("Read-only");
    expect(requests[0]!.textContent).toContain("with your own login");
    expect(requests[0]!.textContent).toContain("every 30 minutes");
    expect(screen.queryByTestId("doppel-empty")).toBeNull();
    await fireEvent.click(within(requests[0]!).getByText("Allow"));
    await fireEvent.click(within(requests[0]!).getByText("Not this one"));
    expect(called("doppel_probe_set")).toEqual([
      { projectSlug: "p", id: "p1p1p1", status: "allowed" },
      { projectSlug: "p", id: "p1p1p1", status: "denied" },
    ]);
  });

  it("opens with what happened while you were away", () => {
    panel(view({ brief: "Since you were last here (2 days ago): 2 new things for you." }));
    expect(screen.getByTestId("doppel-brief").textContent).toContain("2 new things for you");
    cleanup();
    panel();
    expect(screen.queryByTestId("doppel-brief")).toBeNull();
  });

  it("keeps the last briefing reachable, folded to one line", async () => {
    panel();
    expect(screen.queryByTestId("doppel-inbox-briefing")).toBeNull();
    cleanup();
    setDoppelBriefing({
      sinceMs: 0,
      untilMs: 3 * 3600_000,
      looks: 9,
      costMicros: 0,
      raised: [],
      handled: [{ projectSlug: "p", id: "h1", title: "Bump tauri", kind: "risk", status: "done" }],
      merged: [],
      checked: ["ci"],
      blind: [],
    });
    panel();
    const box = screen.getByTestId("doppel-inbox-briefing");
    expect(box.textContent).toContain("While you were away (3h): handled 1");
    expect(within(box).queryByTestId("doppel-briefing")).toBeNull();
    await fireEvent.click(within(box).getByRole("button"));
    expect(within(box).getByTestId("doppel-briefing-handled").textContent).toContain("Bump tauri");
    expect(within(box).getByTestId("doppel-briefing-cost").textContent).toBe("9 looks");
  });

  it("wears the face in its header, asleep while paused", () => {
    panel(view({ paused: true }));
    const face = screen.getByTestId("doppel-face");
    expect(face.dataset.presence).toBe("paused");
    expect(face.querySelector('[data-testid="doppel-figure"]')!.getAttribute("data-mood")).toBe(
      "asleep",
    );
  });

  it("counts each lifecycle stage and filters by it", async () => {
    panel(
      view({
        items: [
          item({ id: "aaaaaa", title: "An idea", watch: "ideas", kind: "next" }),
          item({ id: "bbbbbb", title: "A loose end" }),
          item({ id: "cccccc", title: "A CVE", watch: "security_alerts", kind: "risk" }),
          item({ id: "dddddd", title: "Red CI", watch: "ci", kind: "risk" }),
        ],
      }),
    );
    const strip = screen.getByTestId("doppel-lifecycle");
    const label = (stage: string) =>
      strip.querySelector(`[data-stage="${stage}"]`)!.textContent!.trim();
    expect(["ideate", "plan", "build", "review", "ship", "operate"].map(label)).toEqual([
      "ideate 1",
      "plan",
      "build 1",
      "review",
      "ship 2",
      "operate",
    ]);
    await fireEvent.click(strip.querySelector('[data-stage="ship"]')!);
    expect(screen.getAllByTestId("doppel-item").map((c) => c.textContent)).toEqual([
      expect.stringContaining("A CVE"),
      expect.stringContaining("Red CI"),
    ]);
    await fireEvent.click(strip.querySelector('[data-stage="review"]')!);
    expect(screen.getByTestId("doppel-empty").textContent).toBe("Nothing open in review.");
  });

  it("stays scoped to the project until asked for everything", async () => {
    panel(view({ items: [item({ title: "Here" })] }), {
      others: [
        {
          project: OTHER,
          view: view({
            projectSlug: "q",
            unseen: 1,
            items: [item({ id: "ffffff", title: "There", watch: "ci" })],
            thread: [{ seq: 1, atMs: 5, role: "event", text: "New: There", itemId: "ffffff" }],
          }),
        },
      ],
    });
    expect(screen.getAllByTestId("doppel-item")).toHaveLength(1);
    expect(screen.queryByText("There")).toBeNull();

    await fireEvent.click(screen.getByTestId("doppel-scope"));
    const cards = screen.getAllByTestId("doppel-item");
    expect(cards).toHaveLength(2);
    // Lifecycle order: build before ship. Each card says whose it is.
    expect(cards[0]!.textContent).toContain("Project · build");
    expect(cards[1]!.textContent).toContain("Other · ship");
    expect(screen.getByTestId("doppel-message").textContent).toContain("Other");
    // Its cards were rendered (no observer here), so the other project was shown.
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([
        { projectSlug: "p", itemIds: ["ab12cd"] },
        { projectSlug: "q", itemIds: ["ffffff"] },
      ]),
    );
  });

  it("keeps another project's brief until its content was actually shown", async () => {
    const io = fakeIntersection();
    const there = view({
      projectSlug: "q",
      unseen: 1,
      brief: "Since you were last here (1 day ago): 1 new thing for you.",
      items: [item({ id: "ffffff", title: "There", watch: "ci" })],
    });
    panel(view({ items: [item({ title: "Here" })] }), {
      others: [{ project: OTHER, view: there }],
    });
    io.reveal(screen.getByTestId("doppel-item"));
    await waitFor(() => expect(called("doppel_mark_seen")).toHaveLength(1));
    // Switching to every project is not reading them.
    await fireEvent.click(screen.getByTestId("doppel-scope"));
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(1);
    // Its brief is shown with the rest of its content, tagged with its name.
    const briefs = screen.getAllByTestId("doppel-brief");
    expect(briefs.map((b) => b.textContent)).toEqual([
      "Other · Since you were last here (1 day ago): 1 new thing for you.",
    ]);
    const card = screen.getAllByTestId("doppel-item").find((c) => c.textContent?.includes("There"));
    io.reveal(card!);
    await waitFor(() =>
      expect(called("doppel_mark_seen")[1]).toEqual({ projectSlug: "q", itemIds: ["ffffff"] }),
    );
  });

  it("offers no scope switch when there is only one project", () => {
    panel();
    expect(screen.queryByTestId("doppel-scope")).toBeNull();
  });

  it("leaves a dismissed card in place for a moment, with an undo", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      panel(view({ items: [item(), item({ id: "bbbbbb", title: "Claimed", status: "claimed" })] }));
      const menu = async (title: string, choice: string) => {
        await fireEvent.keyDown(screen.getByLabelText(`More actions for: ${title}`), {
          key: "Enter",
        });
        // Kobalte selects a menu item on Enter (or a primary pointer-up).
        await fireEvent.keyDown(await screen.findByText(choice), { key: "Enter" });
      };
      await menu("Cover the retry path with a test", "Dismiss — not interested");
      expect(called("doppel_item_dismiss")).toEqual([
        { projectSlug: "p", id: "ab12cd", reason: "not_wanted" },
      ]);
      const row = screen.getByTestId("doppel-undo");
      expect(row.textContent).toContain("Dismissed · Cover the retry path with a test");
      await fireEvent.click(within(row).getByText("Undo"));
      expect(called("doppel_item_restore")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
      expect(screen.queryByTestId("doppel-undo")).toBeNull();

      // A snooze says so too, and the note goes away on its own.
      await menu("Cover the retry path with a test", "Remind me tomorrow");
      expect(screen.getByTestId("doppel-undo").textContent).toContain("Snoozed until tomorrow");
      vi.advanceTimersByTime(8_000);
      await Promise.resolve();
      expect(screen.queryByTestId("doppel-undo")).toBeNull();

      // Putting back a claimed card would drop its session: no undo there.
      await menu("Claimed", "Dismiss — it's wrong");
      expect(screen.getByTestId("doppel-undo").textContent).toContain("Dismissed · Claimed");
      expect(within(screen.getByTestId("doppel-undo")).queryByText("Undo")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("puts a card back at once and says so when dismissing it fails", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_item_dismiss") throw "ledger write failed";
      return null;
    });
    panel(view({ items: [item()] }));
    await fireEvent.keyDown(
      screen.getByLabelText("More actions for: Cover the retry path with a test"),
      { key: "Enter" },
    );
    await fireEvent.keyDown(await screen.findByText("Dismiss — not interested"), {
      key: "Enter",
    });
    await waitFor(() => expect(screen.queryByTestId("doppel-undo")).toBeNull());
    expect(screen.getAllByTestId("doppel-item")).toHaveLength(1);
    expect(screen.getByTestId("doppel-hint").textContent).toContain("it is still open");
  });

  it("frees a card's start button and says why when recording the session fails", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_item_started") throw "ledger write failed";
      return null;
    });
    panel(view({ items: [item()] }));
    const start = screen.getByLabelText("Start a session on: Cover the retry path with a test");
    await fireEvent.click(start);
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("ledger write failed"),
    );
    expect((start as HTMLButtonElement).disabled).toBe(false);
  });

  it("gives back an instruction for all projects that could not be saved", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_global_rule_add") throw "config.toml could not be parsed";
      return null;
    });
    panel();
    await fireEvent.click(screen.getByText("Setup"));
    const input = screen.getByLabelText("New instruction") as HTMLInputElement;
    await fireEvent.input(input, { target: { value: "never touch migrations" } });
    await fireEvent.click(screen.getByRole("switch", { name: "For all projects" }));
    await fireEvent.click(within(screen.getByTestId("doppel-rules")).getByText("Add"));
    await waitFor(() => expect(input.value).toBe("never touch migrations"));
    expect(screen.getByTestId("doppel-hint").textContent).toContain(
      "config.toml could not be parsed",
    );
  });

  it("keeps recently closed items folded until asked, then lets them be restored", async () => {
    panel(view({ closed: [item({ status: "done", note: "merged", title: "Old gap" })] }));
    expect(screen.queryByTestId("doppel-closed-item")).toBeNull();
    await fireEvent.click(screen.getByText(/Recently closed/));
    expect(screen.getByTestId("doppel-closed-item").textContent).toContain("done — merged");
    await fireEvent.click(screen.getByText("restore"));
    expect(called("doppel_item_restore")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
  });
});

describe("<DoppelPanel> conversation", () => {
  it("renders messages with roles, item references, code and their age", () => {
    panel(
      view({
        items: [item()],
        thread: [
          { seq: 1, atMs: 1, role: "event", text: "New: Cover the retry path", itemId: "ab12cd" },
          { seq: 2, atMs: 2, role: "user", text: "why does this matter?" },
          {
            seq: 3,
            atMs: 3,
            role: "doppel",
            text: "I would run `fly status -a web` to see.",
            itemId: "ab12cd",
          },
        ],
      }),
    );
    const messages = screen.getAllByTestId("doppel-message");
    expect(messages.map((m) => m.dataset.role)).toEqual(["event", "user", "doppel"]);
    expect(messages[2]!.textContent).toContain("re: Cover the retry path with a test");
    expect(messages[0]!.textContent).not.toContain("re:");
    expect(messages[2]!.querySelector("code")!.textContent).toBe("fly status -a web");
    expect(messages[2]!.textContent).not.toContain("`");
    // Every message says how old it is, not only events.
    expect(messages[1]!.textContent).toMatch(/· \d+d$/);
  });

  it("keeps the conversation in its own region, apart from the cards", () => {
    panel(
      view({
        items: [item()],
        thread: [{ seq: 1, atMs: 1, role: "doppel", text: "hello" }],
      }),
    );
    const thread = screen.getByTestId("doppel-thread");
    expect(within(thread).getByTestId("doppel-message")).toBeTruthy();
    expect(within(thread).queryByTestId("doppel-item")).toBeNull();
    expect(thread.className).toContain("overflow-y-auto");
  });

  it("sends a message on Enter and clears the box", async () => {
    panel();
    const box = screen.getByLabelText("Message Doppel") as HTMLTextAreaElement;
    await fireEvent.input(box, { target: { value: "stop flagging dependabot PRs" } });
    await fireEvent.keyDown(box, { key: "Enter" });
    expect(called("doppel_send")).toEqual([
      { projectSlug: "p", text: "stop flagging dependabot PRs" },
    ]);
    await waitFor(() => expect(box.value).toBe(""));
  });

  it("does not send on Shift+Enter or when empty", async () => {
    panel();
    const box = screen.getByLabelText("Message Doppel");
    await fireEvent.keyDown(box, { key: "Enter" });
    await fireEvent.input(box, { target: { value: "line one" } });
    await fireEvent.keyDown(box, { key: "Enter", shiftKey: true });
    expect(called("doppel_send")).toHaveLength(0);
  });

  it("gives the message back and says why when Doppel could not take it", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_send") throw "no_harness";
      return null;
    });
    panel();
    const box = screen.getByLabelText("Message Doppel") as HTMLTextAreaElement;
    await fireEvent.input(box, { target: { value: "hello" } });
    await fireEvent.click(screen.getByText("Send"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("no harness"),
    );
    expect(box.value).toBe("hello");
    await fireEvent.click(screen.getByLabelText("Dismiss"));
    expect(screen.queryByTestId("doppel-hint")).toBeNull();
  });

  it("gives a refused message back to the project it was written to", async () => {
    let refuse: (reason: string) => void = () => {};
    invoke.mockImplementation((cmd: unknown) =>
      cmd === "doppel_send" ? new Promise((_, reject) => (refuse = reject)) : Promise.resolve(null),
    );
    const [shown, setShown] = createSignal({ view: view(), project: PROJECT });
    render(() => <DoppelPanel view={shown().view} project={shown().project} />);
    const box = screen.getByLabelText("Message Doppel") as HTMLTextAreaElement;
    await fireEvent.input(box, { target: { value: "look at the flaky test" } });
    await fireEvent.click(screen.getByText("Send"));
    // The panel moves on to another project before Doppel answers.
    setShown({ view: view({ projectSlug: "q" }), project: OTHER });
    refuse("already_running");
    await waitFor(() => expect(screen.getByTestId("doppel-hint")).toBeTruthy());
    expect(doppelDraft("p")).toBe("look at the flaky test");
    expect(doppelDraft("q")).toBe("");
    expect(box.value).toBe("");
    setDoppelDraft("q", "");
  });

  it("says so when a health check could not be allowed or a fact not forgotten", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_probe_set") throw "ledger write failed";
      if (cmd === "doppel_knowledge_forget") throw "ledger is locked";
      return null;
    });
    panel(view({ knowledge: { facts: [], probes: [probe()], lastStudyMs: 0 } }));
    await fireEvent.click(
      within(screen.getByTestId("doppel-request")).getByLabelText(
        "Allow health check: fly status -a raum-web",
      ),
    );
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Could not allow it: ledger write failed",
      ),
    );
    cleanup();
    panel(
      view({
        knowledge: {
          facts: [{ id: "f1f1f1", topic: "deploy", text: "Runs on Fly.io", atMs: 1 }],
          probes: [],
          lastStudyMs: 0,
        },
      }),
    );
    await fireEvent.click(screen.getByText("Setup"));
    await fireEvent.click(screen.getByLabelText("Forget: Runs on Fly.io"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Could not forget it: ledger is locked",
      ),
    );
  });

  it("does not lose a half-written message when the inbox closes", async () => {
    const first = panel();
    await fireEvent.input(screen.getByLabelText("Message Doppel"), {
      target: { value: "half a thought" },
    });
    first.unmount();
    panel();
    expect((screen.getByLabelText("Message Doppel") as HTMLTextAreaElement).value).toBe(
      "half a thought",
    );
  });

  it("puts the cursor in the message box when opened by the shortcut", () => {
    panel(view(), { focusComposer: true });
    expect(document.activeElement).toBe(screen.getByLabelText("Message Doppel"));
  });

  it("shows the project's tempo and what Doppel itself consumed", () => {
    panel(
      view({
        tempo: "production",
        runsToday: 3,
        scoutsToday: 2,
        tokensToday: 42_000,
        costTodayUsd: 0.03,
      }),
    );
    const usage = screen.getByTestId("doppel-usage");
    expect(usage.textContent).toBe(
      "production · 3/40 checks · 2 researched · 42k tokens · $0.03 today",
    );
    expect(usage.getAttribute("title")).toContain("operating and researching");
  });
});

describe("<DoppelPanel> setup", () => {
  const setup = async (v = view()) => {
    panel(v);
    await fireEvent.click(screen.getByRole("tab", { name: "Setup" }));
    return screen.getByTestId("doppel-setup");
  };

  it("lists every watch with a switch that mutes and un-mutes it", async () => {
    const el = await setup(
      view({
        rules: [
          {
            id: "r1r1r1",
            text: "Do not flag: Dependabot",
            watch: "dependabot_prs",
            createdAtMs: 1,
          },
          {
            id: "l1l1l1",
            text: "Stopped raising improvement ideas: the last 3 went unanswered.",
            watch: "ideas",
            createdAtMs: 1,
            learned: true,
          },
        ],
        globalMuted: ["issues"],
      }),
    );
    const row = (id: string) => el.querySelector(`[data-watch="${id}"]`)! as HTMLElement;
    const toggle = (id: string) => within(row(id)).getByRole("switch");
    expect(toggle("security_alerts").getAttribute("aria-checked")).toBe("true");
    expect(toggle("dependabot_prs").getAttribute("aria-checked")).toBe("false");
    expect(row("issues").textContent).toContain("off in all projects");
    expect(row("ideas").textContent).toContain("it stopped by itself");

    await fireEvent.click(toggle("security_alerts"));
    expect(called("doppel_rule_add")).toEqual([
      { projectSlug: "p", text: "Do not flag: Security alerts", watch: "security_alerts" },
    ]);
    await fireEvent.click(toggle("dependabot_prs"));
    expect(called("doppel_rule_remove")).toEqual([{ projectSlug: "p", id: "r1r1r1" }]);
    await fireEvent.click(toggle("issues"));
    expect(called("doppel_global_rule_remove")).toEqual([{ text: null, watch: "issues" }]);
    // A watch that is off here can be switched off everywhere, explicitly.
    await fireEvent.click(within(row("dependabot_prs")).getByText("off everywhere"));
    expect(called("doppel_global_rule_add")).toEqual([
      { text: "Do not flag: Dependabot pull requests", watch: "dependabot_prs" },
    ]);
  });

  it("does not let a watch it cannot read look healthy", async () => {
    const el = await setup(
      view({
        blind: { security_alerts: "gh is not signed in", ci: "gh is not signed in" },
        rules: [{ id: "m1m1m1", text: "Do not flag: CI", watch: "ci", createdAtMs: 1 }],
      }),
    );
    const row = (id: string) => el.querySelector(`[data-watch="${id}"]`)!.textContent;
    expect(row("security_alerts")).toContain("can't read: gh is not signed in");
    // Switched off anyway: nothing to warn about.
    expect(row("ci")).not.toContain("can't read");
    expect(row("issues")).not.toContain("can't read");
  });

  it("lists what it has learned about you, each forgettable", async () => {
    const el = await setup();
    expect(within(el).getByTestId("doppel-lessons").textContent).toContain(
      "Nothing yet. Doppel thinks its reports over once a few have been acted on or dismissed.",
    );
    cleanup();
    await setup(
      view({
        lessons: [
          {
            id: "l1",
            text: "Security fixes for prod",
            kind: "values",
            createdAtMs: 1,
            updatedAtMs: 1,
          },
          { id: "l2", text: "Lint nits", kind: "avoids", createdAtMs: 1, updatedAtMs: 1 },
          {
            id: "l3",
            text: "Small PRs, one per fix",
            kind: "habit",
            createdAtMs: 1,
            updatedAtMs: 1,
          },
        ],
      }),
    );
    expect(screen.getAllByTestId("doppel-lesson").map((l) => l.textContent)).toEqual([
      "acts on Security fixes for prodforget",
      "leaves alone Lint nitsforget",
      "how you work Small PRs, one per fixforget",
    ]);
    await fireEvent.click(screen.getByLabelText("Forget: Lint nits"));
    expect(called("doppel_lesson_forget")).toEqual([{ projectSlug: "p", id: "l2" }]);
  });

  it("offers to switch a watch off everywhere when it is off in several projects", async () => {
    await setup(view({ suggestGlobalMute: ["dependabot_prs"] }));
    await fireEvent.click(within(screen.getByTestId("doppel-suggest")).getByText("Off everywhere"));
    expect(called("doppel_global_rule_add")).toEqual([
      { text: "Do not flag: Dependabot pull requests", watch: "dependabot_prs" },
    ]);
  });

  it("lists instructions (yours, learned, global), removes them and adds one", async () => {
    await setup(
      view({
        rules: [
          { id: "t1t1t1", text: "Never touch migrations", createdAtMs: 1 },
          {
            id: "l1l1l1",
            text: "Stopped raising improvement ideas: the last 3 went unanswered.",
            watch: "ideas",
            createdAtMs: 1,
            learned: true,
          },
          // A plain watch mute is shown as a switch above, not as a sentence here.
          { id: "m1m1m1", text: "Do not flag: CI", watch: "ci", createdAtMs: 1 },
        ],
        globalInstructions: ["Answer in German"],
      }),
    );
    const rules = screen.getByTestId("doppel-rules");
    expect(rules.textContent).toContain("Never touch migrations");
    expect(rules.querySelector('[data-learned="true"]')!.textContent).toContain("it learned this");
    expect(rules.textContent).toContain("Answer in German · all projects");
    expect(rules.textContent).not.toContain("Do not flag: CI");

    await fireEvent.click(screen.getByLabelText("Remove instruction: Never touch migrations"));
    await fireEvent.click(screen.getByLabelText("Remove global instruction: Answer in German"));
    expect(called("doppel_rule_remove")).toEqual([{ projectSlug: "p", id: "t1t1t1" }]);
    expect(called("doppel_global_rule_remove")).toEqual([
      { text: "Answer in German", watch: null },
    ]);

    const input = screen.getByLabelText("New instruction");
    await fireEvent.input(input, { target: { value: "small PRs only" } });
    await fireEvent.keyDown(input, { key: "Enter" });
    await fireEvent.click(screen.getByRole("switch", { name: "For all projects" }));
    await fireEvent.input(input, { target: { value: "be brief" } });
    await fireEvent.keyDown(input, { key: "Enter" });
    expect(called("doppel_rule_add")).toEqual([
      { projectSlug: "p", text: "small PRs only", watch: null },
    ]);
    expect(called("doppel_global_rule_add")).toEqual([{ text: "be brief", watch: null }]);
  });

  it("shows what it knows, with health checks and their last result on demand", async () => {
    await setup(
      view({
        knowledge: {
          lastStudyMs: 5,
          facts: [{ id: "f1f1f1", topic: "deploy", text: "Runs on Fly.io as raum-web", atMs: 1 }],
          probes: [
            probe(),
            probe({
              id: "p2p2p2",
              command: "curl -fsS https://raum.example/healthz",
              purpose: "health endpoint",
              status: "allowed",
              lastRunMs: 9,
              lastExit: 22,
              lastOutput: "curl: (22) 503",
            }),
          ],
        },
      }),
    );
    expect(screen.getByTestId("doppel-fact").textContent).toContain("Runs on Fly.io");
    const probes = screen.getAllByTestId("doppel-probe");
    expect(probes[0]!.textContent).toContain("waiting for your answer");
    expect(probes[1]!.textContent).toContain("last run failed (exit 22)");
    expect(screen.queryByText("curl: (22) 503")).toBeNull();
    await fireEvent.click(screen.getByText("curl -fsS https://raum.example/healthz"));
    expect(screen.getByText("curl: (22) 503")).toBeTruthy();

    await fireEvent.click(screen.getByLabelText("Allow health check: fly status -a raum-web"));
    await fireEvent.click(
      screen.getByLabelText("Do not run: curl -fsS https://raum.example/healthz"),
    );
    expect(called("doppel_probe_set")).toEqual([
      { projectSlug: "p", id: "p1p1p1", status: "allowed" },
      { projectSlug: "p", id: "p2p2p2", status: "denied" },
    ]);
    await fireEvent.click(screen.getByLabelText("Forget: Runs on Fly.io as raum-web"));
    expect(called("doppel_knowledge_forget")).toEqual([{ projectSlug: "p", id: "f1f1f1" }]);
  });

  it("takes a fact or a health check by hand and says why one was refused", async () => {
    invoke.mockImplementation(async (cmd: unknown, args: unknown) => {
      if (cmd === "doppel_knowledge_add" && (args as { asProbe: boolean }).asProbe) {
        throw "`fly deploy` is not a known read-only one";
      }
      return null;
    });
    const el = await setup();
    expect(el.textContent).toContain("It has not studied this project yet.");
    const fact = screen.getByLabelText("New fact") as HTMLInputElement;
    await fireEvent.input(fact, { target: { value: "prod is on Fly" } });
    await fireEvent.keyDown(fact, { key: "Enter" });
    await waitFor(() => expect(fact.value).toBe(""));

    await fireEvent.click(screen.getByRole("switch", { name: "It is a health check" }));
    const check = screen.getByLabelText("New health check") as HTMLInputElement;
    await fireEvent.input(check, { target: { value: "fly deploy" } });
    await fireEvent.keyDown(check, { key: "Enter" });
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("not a known read-only"),
    );
    // A refused command stays in the box so it can be corrected.
    expect(check.value).toBe("fly deploy");
    expect(called("doppel_knowledge_add")).toEqual([
      { projectSlug: "p", text: "prod is on Fly", asProbe: false },
      { projectSlug: "p", text: "fly deploy", asProbe: true },
    ]);
    await fireEvent.click(screen.getByText("study the project again"));
    expect(called("doppel_study")).toEqual([{ projectSlug: "p" }]);
  });

  it("says where it is in getting to know the project, and studies it once at a time", async () => {
    const knowing = (h: ReturnType<typeof hydration>) =>
      view({ knowledge: { facts: [], probes: [], lastStudyMs: 0, hydration: h } });
    await setup(
      knowing(
        hydration("done", {
          finishedAtMs: Date.now() - 2 * 3_600_000,
          sessionsRead: 31,
          docsRead: 4,
        }),
      ),
    );
    const line = screen.getByTestId("doppel-hydration");
    expect(line.textContent).toBe("Studied 2h ago · 31 chats · 4 docs");
    expect(line.getAttribute("data-state")).toBe("done");
    const again = screen.getByText("study the project again") as HTMLButtonElement;
    expect(again.disabled).toBe(false);
    expect(again.title).toContain("docs, the past chats of every harness");
    expect(again.title).toContain("nothing secret");

    cleanup();
    await setup(knowing(hydration("running", { phase: "chats" })));
    expect(screen.getByTestId("doppel-hydration").textContent).toBe(
      "Studying this project — reading its chats…",
    );
    expect((screen.getByText("study the project again") as HTMLButtonElement).disabled).toBe(true);

    cleanup();
    await setup(knowing(hydration("failed", { reason: "the harness timed out" })));
    const failed = screen.getByTestId("doppel-hydration");
    expect(failed.textContent).toBe(
      "Could not study this project — the harness timed out. It will try again.",
    );
    // A failure is said, not coloured.
    expect(failed.className).toContain("text-muted-foreground");
    expect(failed.getAttribute("data-state")).toBe("failed");
  });

  it("groups what it knows by topic and folds long groups", async () => {
    const fact = (id: string, topic: string) => ({ id, topic, text: `${topic} ${id}`, atMs: 1 });
    await setup(
      view({
        knowledge: {
          facts: [
            fact("c1", "command"),
            fact("n1", "note"),
            fact("d1", "deploy"),
            fact("s1", "stack"),
            fact("c2", "command"),
            fact("x1", "ci"),
            fact("s2", "stack"),
            fact("c3", "command"),
            fact("s3", "stack"),
            fact("p1", "purpose"),
            fact("c4", "command"),
            fact("s4", "stack"),
            fact("c5", "command"),
          ],
          probes: [],
          lastStudyMs: 0,
          hydration: hydration("done", { finishedAtMs: Date.now() }),
        },
      }),
    );
    const groups = screen.getAllByTestId("doppel-fact-group");
    expect(groups.map((g) => g.querySelector("h4")!.textContent)).toEqual([
      "What it is",
      "Stack",
      "Commands",
      "Deployment",
      "Ci",
      "Notes",
    ]);
    const facts = (g: HTMLElement) =>
      within(g)
        .getAllByTestId("doppel-fact")
        .map((li) => li.querySelector("span")!.textContent);
    // One fact too many is not worth a fold.
    expect(facts(groups[1]!)).toEqual(["stack s1", "stack s2", "stack s3", "stack s4"]);
    expect(within(groups[1]!).queryByTestId("doppel-fact-more")).toBeNull();

    const commands = groups[2]!;
    expect(facts(commands)).toEqual(["command c1", "command c2", "command c3"]);
    const more = within(commands).getByTestId("doppel-fact-more");
    expect(more.textContent).toBe("show 2 more");
    expect(more.getAttribute("aria-expanded")).toBe("false");
    await fireEvent.click(more);
    expect(facts(commands)).toEqual([
      "command c1",
      "command c2",
      "command c3",
      "command c4",
      "command c5",
    ]);
    expect(more.textContent).toBe("show fewer");
    expect(more.getAttribute("aria-expanded")).toBe("true");
    await fireEvent.click(screen.getByLabelText("Forget: command c5"));
    expect(called("doppel_knowledge_forget")).toEqual([{ projectSlug: "p", id: "c5" }]);
    await fireEvent.click(more);
    expect(facts(commands)).toHaveLength(3);
  });

  it("opens the Doppel section of app Settings from Setup", async () => {
    const el = await setup();
    const link = within(el).getByRole("button", { name: "Doppel settings" });
    const navigate = vi.fn();
    window.addEventListener("raum:open-settings", navigate);
    try {
      await fireEvent.click(link);
      expect(navigate).toHaveBeenCalledWith(
        expect.objectContaining({ detail: { section: "doppel" } }),
      );
    } finally {
      window.removeEventListener("raum:open-settings", navigate);
    }
  });
});

const source = (over: Partial<DoppelSource> = {}): DoppelSource => ({
  id: "custom.migrations",
  kind: "watch",
  label: "migrations",
  stage: "ship",
  origin: "project",
  outsideWritten: false,
  status: "active",
  command: "ls migrations",
  everyMinutes: 30,
  report: "change",
  ...over,
});
const builtin = (id: string, over: Partial<DoppelSource> = {}): DoppelSource => ({
  id,
  kind: "builtin",
  label: id,
  stage: "ship",
  feed: "github",
  outsideWritten: false,
  status: "active",
  ...over,
});
const projectConfig = (over: Partial<DoppelProjectConfig> = {}): DoppelProjectConfig => ({
  enabled: true,
  paused: false,
  settings: view().settings,
  local: true,
  repo: true,
  overridden: [],
  ignored: [],
  ...over,
});

describe("<DoppelPanel> what the repository asks to run", () => {
  it("pins a watch or routine waiting for consent above the cards, with the exact text", async () => {
    panel(
      view({
        items: [item()],
        sources: [
          source({
            origin: "repo",
            status: "needs_consent",
            consentHash: "watch-definition",
            outsideWritten: true,
          }),
          source({
            id: "routine.weekly",
            kind: "routine",
            label: "weekly review",
            origin: "repo",
            status: "needs_consent",
            consentHash: "routine-definition",
            command: undefined,
            instruction: "Summarise what changed in the API this week.",
            schedule: "every Monday at 09:00",
          }),
          source({ id: "custom.mine", label: "mine", status: "active" }),
        ],
      }),
    );
    const asks = screen.getAllByTestId("doppel-consent");
    expect(asks.map((a) => a.dataset.source)).toEqual(["custom.migrations", "routine.weekly"]);
    expect(asks[0]!.textContent).toContain("The repository asks Doppel to run this check:");
    expect(asks[0]!.textContent).toContain("ls migrations");
    expect(asks[0]!.textContent).toContain("never runs until you allow it");
    expect(asks[1]!.textContent).toContain("Summarise what changed in the API this week.");
    expect(asks[1]!.textContent).toContain("every Monday at 09:00");
    // It blocks, so it comes before the cards.
    const card = screen.getByTestId("doppel-item");
    expect(asks[1]!.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await fireEvent.click(within(asks[0]!).getByText("Allow"));
    await fireEvent.click(within(asks[1]!).getByText("Not this one"));
    expect(called("doppel_source_consent")).toEqual([
      { projectSlug: "p", id: "custom.migrations", consentHash: "watch-definition", allow: true },
      { projectSlug: "p", id: "routine.weekly", consentHash: "routine-definition", allow: false },
    ]);
  });

  it("is not an empty inbox while something waits for consent", () => {
    panel(view({ sources: [source({ origin: "repo", status: "needs_consent" })] }));
    expect(screen.queryByTestId("doppel-empty")).toBeNull();
  });
});

describe("<DoppelPanel> setup: sources and project settings", () => {
  const setup = async (v = view()) => {
    panel(v);
    await fireEvent.click(screen.getByRole("tab", { name: "Setup" }));
    return screen.getByTestId("doppel-setup");
  };

  it("lists custom watches and routines with what they run, when, and whether they do", async () => {
    const now = Date.now();
    const el = await setup(
      view({
        sources: [
          builtin("ci"),
          source({ lastRunMs: now - 4 * 60_000, lastExit: 0, lastOutput: "0001_init.sql" }),
          source({
            id: "custom.deploys",
            label: "deploys",
            origin: "global",
            command: "fly status -a app",
            report: "failure",
            status: "refused",
            reason: "fly is not allowed to `deploy`",
          }),
          source({
            id: "routine.weekly",
            kind: "routine",
            label: "weekly review",
            command: undefined,
            instruction: "Summarise the week.",
            schedule: "every Monday at 09:00",
            lastFiredMs: now - 2 * 86_400_000,
            nextDueMs: now + 3.5 * 3_600_000,
          }),
        ],
        blind: { "custom.migrations": "exit 127" },
      }),
    );
    const rows = within(el).getAllByTestId("doppel-source");
    expect(rows.map((r) => r.dataset.source)).toEqual([
      "custom.migrations",
      "custom.deploys",
      "routine.weekly",
    ]);
    expect(rows[0]!.textContent).toContain("migrations · watch · from this project's settings");
    expect(rows[0]!.textContent).toContain("ls migrations");
    expect(rows[0]!.textContent).toContain(
      "every 30 min · speaks up when its output changes · last run 4m ago, exit 0",
    );
    expect(rows[0]!.textContent).toContain("can't read: exit 127");
    expect(rows[1]!.textContent).toContain("refused: fly is not allowed to `deploy`");
    // A refused one has nothing to switch.
    expect(within(rows[1]!).queryByRole("switch")).toBeNull();
    expect(rows[2]!.textContent).toContain("“Summarise the week.”");
    expect(rows[2]!.textContent).toContain("every Monday at 09:00 · last ran 2d ago · next in 3h");
    // Its last output on demand.
    expect(rows[0]!.querySelector("pre")).toBeNull();
    await fireEvent.click(within(rows[0]!).getByText("migrations"));
    expect(rows[0]!.querySelector("pre")!.textContent).toBe("0001_init.sql");
    // The built-ins stay in their own list.
    expect(el.querySelector('[data-watch="ci"]')).toBeTruthy();
    expect(screen.getByTestId("doppel-sources-pointer").textContent).toContain(".raum.toml");
  });

  it("switches a custom source off for this project, and back on from wherever it was off", async () => {
    const el = await setup(
      view({
        sources: [source(), source({ id: "custom.off", label: "off one", status: "muted" })],
        rules: [
          { id: "r9r9r9", text: "stop flagging off one", watch: "custom.off", createdAtMs: 1 },
        ],
        globalMuted: ["custom.off"],
      }),
    );
    const [on, off] = within(el).getAllByTestId("doppel-source");
    expect(within(on!).getByRole("switch").getAttribute("aria-checked")).toBe("true");
    expect(within(off!).getByRole("switch").getAttribute("aria-checked")).toBe("false");
    await fireEvent.click(within(on!).getByRole("switch"));
    await fireEvent.click(within(off!).getByRole("switch"));
    await waitFor(() =>
      expect(called("doppel_source_set_muted")).toEqual([
        { projectSlug: "p", id: "custom.migrations", muted: true },
        { projectSlug: "p", id: "custom.off", muted: false },
      ]),
    );
    expect(called("doppel_rule_remove")).toEqual([{ projectSlug: "p", id: "r9r9r9" }]);
    expect(called("doppel_global_rule_remove")).toEqual([{ text: null, watch: "custom.off" }]);
  });

  it("shows a built-in watch a project file switched off as off, and can switch it back on", async () => {
    const el = await setup(
      view({ sources: [builtin("ci", { status: "muted" }), builtin("issues")] }),
    );
    const row = el.querySelector('[data-watch="ci"]') as HTMLElement;
    expect(row.textContent).toContain("switched off in a project file");
    const toggle = within(row).getByRole("switch");
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await fireEvent.click(toggle);
    expect(called("doppel_source_set_muted")).toEqual([
      { projectSlug: "p", id: "ci", muted: false },
    ]);
    // Only the watches the backend lists.
    expect(el.querySelector('[data-watch="pull_requests"]')).toBeNull();
  });

  it("shows each effective project override and its source", async () => {
    const el = await setup(
      view({
        projectConfig: projectConfig({
          settings: { ...view().settings, fix: "off", heartbeatMinutes: 60 },
          overridden: [
            { key: "fix", from: "repo" },
            { key: "heartbeat_minutes", from: "project" },
          ],
        }),
      }),
    );
    const section = within(el).getByTestId("doppel-project-settings");
    const notes = within(section)
      .getAllByRole("listitem")
      .map((n) => n.textContent);
    expect(notes).toEqual([
      "Fixing in a worktree · never · set by the repository",
      "Checking connected services · every 60 min · set by this project",
    ]);
  });

  it("lists other project settings and what the repository asked for and was refused", async () => {
    const el = await setup(
      view({
        projectConfig: projectConfig({
          overridden: [
            { key: "max_open", from: "project" },
            { key: "instructions", from: "repo" },
            { key: "fix", from: "repo" },
          ],
          ignored: ["research", "harness", "watches.lint"],
        }),
      }),
    );
    const section = within(el).getByTestId("doppel-project-settings");
    expect(section.textContent).toContain("Cards open at most · set by this project");
    expect(section.textContent).toContain("Extra instructions · set by the repository");
    expect(within(section).getByTestId("doppel-ignored").textContent).toContain(
      "investigate more freely",
    );
    expect(section.textContent).toContain("choose which harness runs");
    expect(section.textContent).toContain("add the watch “lint”");
  });

  it("has no project section when no project file says anything", async () => {
    const el = await setup(view({ projectConfig: projectConfig({ local: false, repo: false }) }));
    expect(within(el).queryByTestId("doppel-project-settings")).toBeNull();
  });
});

describe("<DoppelPanel> working for you", () => {
  const fixing = item({
    id: "fix111",
    title: "Fix the retry path",
    status: "claimed",
    claimedBy: "raum-codex-1",
    claimedHarness: "codex",
    dispatched: true,
    dispatchAuto: true,
    dispatchedAtMs: Date.now() - 60_000,
    fixBranch: "doppel/retry-1a2b",
    fixWorktree: "/wt/retry",
  });
  const landed = item({
    id: "land11",
    title: "Bump the lockfile",
    status: "landed",
    claimedBy: "raum-claude-2",
    dispatched: true,
    dispatchedAtMs: Date.now() - 120_000,
  });
  const withPr = item({
    id: "pr1111",
    title: "Pin the action versions",
    status: "done",
    claimedBy: "raum-claude-3",
    dispatched: true,
    dispatchedAtMs: Date.now() - 180_000,
    pr: { number: 42, url: "https://github.com/o/r/pull/42", state: "open", checks: "pending" },
  });

  it("is not there while Doppel has nothing under way", () => {
    panel(view({ items: [item(), item({ id: "bbbbbb", status: "claimed", claimedBy: "s" })] }));
    expect(screen.queryByTestId("doppel-working")).toBeNull();
  });

  it("lists the sessions it started and the investigations under way, above the cards", async () => {
    panel(
      view({
        items: [fixing, landed, item({ id: "open11", title: "Is the cache safe?", kind: "risk" })],
        closed: [withPr],
        activity: [
          activity("researching", {
            itemId: "open11",
            auto: true,
            startedAtMs: Date.now() - 5_000,
          }),
          activity("ideas", { startedAtMs: Date.now() - 1_000 }),
          activity("looking"),
        ],
      }),
    );
    const block = screen.getByTestId("doppel-working");
    expect(block.textContent).toContain("Working for you");
    // Above the cards.
    const firstCard = screen.getAllByTestId("doppel-item")[0]!;
    expect(
      block.compareDocumentPosition(firstCard) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    const rows = within(block).getAllByTestId("doppel-working-row");
    // What is running first, newest first; then what waits on a result.
    const text = rows.map((r) => r.textContent);
    expect(text[0]).toMatch(/^Ideas for this projectinvestigating[12]s$/);
    expect(text[1]).toMatch(/^Is the cache safe\?investigating · on its own[56]s$/);
    expect(text[2]).toBe(
      "Fix the retry pathdoppel/retry-1a2b · working · on its ownShow the session",
    );
    expect(text[3]).toBe("Bump the lockfilefinished — checking the resultShow the session");
    expect(text[4]).toBe("Pin the action versionsPR #42Show the session");
    // Each row leads with the harness it runs on.
    for (const row of rows) expect(row.querySelector("svg")).toBeTruthy();
    // A headless investigation has no session to show, only how long it has run.
    expect(rows.map((r) => r.dataset.kind)).toEqual([
      "research",
      "research",
      "session",
      "session",
      "session",
    ]);
    expect(within(rows[0]!).queryByText("Show the session")).toBeNull();
    expect(within(rows[0]!).getByTestId("doppel-working-elapsed")).toBeTruthy();
    // The pull request opens.
    await fireEvent.click(within(rows[4]!).getByText("PR #42"));
    expect(openUrl).toHaveBeenCalledWith("https://github.com/o/r/pull/42");
  });

  it("brings the session forward, and says where it worked once it is gone", async () => {
    panel(view({ items: [fixing] }));
    const row = screen.getByTestId("doppel-working-row");
    await fireEvent.click(within(row).getByText("Show the session"));
    expect(screen.getByTestId("doppel-hint").textContent).toContain(
      "That session is no longer running. It worked in /wt/retry.",
    );
  });

  it("names the project in the all-projects scope, and steps aside for a stage filter", async () => {
    panel(view({ items: [item()] }), {
      initialScope: "all",
      others: [{ view: view({ projectSlug: "q", items: [fixing] }), project: OTHER }],
    });
    expect(screen.getByTestId("doppel-working-row").textContent).toContain(
      "Other · doppel/retry-1a2b · working",
    );
    await fireEvent.click(
      screen.getByTestId("doppel-lifecycle").querySelector('[data-stage="build"]')!,
    );
    expect(screen.queryByTestId("doppel-working")).toBeNull();
  });

  it("says in the thread what Doppel is doing, and wears it in the header", () => {
    const thread = [{ seq: 1, atMs: 1, role: "doppel" as const, text: "hello" }];
    panel(
      view({
        unseen: 1,
        thread,
        activity: [activity("studying", { detail: "reading 31 chats" })],
      }),
    );
    expect(screen.getByTestId("doppel-thread-busy").textContent).toBe(
      "studying the project — reading 31 chats…",
    );
    // The header's face shows the work even with something new waiting.
    expect(
      screen
        .getByTestId("doppel-face")
        .querySelector('[data-testid="doppel-figure"]')!
        .getAttribute("data-mood"),
    ).toBe("reading");
    cleanup();
    // An older backend only says a look runs.
    panel(view({ thread, running: true }));
    expect(screen.getByTestId("doppel-thread-busy").textContent).toBe("checking…");
    cleanup();
    panel(view({ thread }));
    expect(screen.queryByTestId("doppel-thread-busy")).toBeNull();
  });

  it("keeps saying it is answering while a message is on its way", async () => {
    let answer: () => void = () => {};
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_send" ? new Promise<void>((r) => (answer = r)) : null,
    );
    panel(view({ thread: [{ seq: 1, atMs: 1, role: "doppel", text: "hello" }] }));
    const box = screen.getByLabelText("Message Doppel");
    await fireEvent.input(box, { target: { value: "why?" } });
    await fireEvent.keyDown(box, { key: "Enter" });
    expect(screen.getByTestId("doppel-thread-busy").textContent).toBe(
      "answering — this takes a few seconds…",
    );
    answer();
    await waitFor(() => expect(screen.queryByTestId("doppel-thread-busy")).toBeNull());
  });
});

describe("<DoppelPanel> a fix's trail", () => {
  it("names the branch a fix runs on and whether Doppel started it by itself", () => {
    panel(
      view({
        items: [
          item({
            status: "claimed",
            claimedBy: "raum-codex-1",
            dispatched: true,
            fixBranch: "doppel/retry-test-1a2b",
            dispatchAuto: true,
          }),
        ],
      }),
    );
    expect(screen.getByTestId("doppel-fix-branch").textContent).toBe(
      "on doppel/retry-test-1a2b · Doppel started it on its own",
    );
  });

  it("reminds on the card that the last fix could not start", () => {
    panel(view({ items: [item({ fixFailedAtMs: Date.now() - 5 * 60_000 })] }));
    expect(screen.getByTestId("doppel-fix-failed").textContent).toBe(
      "The last fix could not start (5m ago); the thread says why.",
    );
  });
});
