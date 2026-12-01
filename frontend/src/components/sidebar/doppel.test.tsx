/**
 * Doppel's contract with its ledger and thread: what the dot shows, that the
 * inbox is laid out so nothing is hidden or pushed away, what a card and a
 * request look like and what their actions do, that writing to it reaches
 * the backend, and that Setup changes exactly what it says.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const openUrl = vi.fn(async (..._args: unknown[]) => undefined);
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: (...a: unknown[]) => openUrl(...a) }));

import { Doppel, DoppelPanel } from "./doppel";
import {
  __resetDoppelForTests,
  __setDoppelViewForTests,
  closeDoppelInbox,
  doppelInbox,
  openDoppelInbox,
  setDoppelDraft,
} from "../../lib/doppel";
import { setSidebarHidden, sidebarHidden } from "../../lib/sidebarVisibility";
import { doppelItem as item, doppelViewFixture as view } from "../../lib/doppel.testkit";
import type { ProjectListItem } from "../../stores/projectStore";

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
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  openUrl.mockClear();
  localStorage.clear();
  setDoppelDraft("p", "");
  setSidebarHidden(false);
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

describe("<Doppel> sidebar line", () => {
  it("renders nothing until the project's view has loaded", () => {
    render(() => <Doppel project={PROJECT} />);
    expect(screen.queryByTestId("doppel-trigger")).toBeNull();
  });

  it("shows presence on the dot and a few words next to it", () => {
    __setDoppelViewForTests(view({ unseen: 2, running: true }));
    render(() => <Doppel project={PROJECT} />);
    // Something new keeps its colour even while Doppel is busy.
    expect(screen.getByTestId("doppel-dot").dataset.presence).toBe("attention");
    expect(screen.getByTestId("doppel-trigger").textContent).toContain("2 new · checking…");
  });

  it("is only the dot when the sidebar is collapsed", () => {
    __setDoppelViewForTests(view({ running: true }));
    render(() => <Doppel project={PROJECT} compact />);
    const trigger = screen.getByTestId("doppel-trigger");
    expect(screen.getByTestId("doppel-dot").dataset.presence).toBe("thinking");
    expect(trigger.textContent).toBe("");
    expect(trigger.getAttribute("aria-label")).toBe("Doppel — checking…");
  });

  it("opens a popover that is as wide as the panel, not the primitive's default", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel project={PROJECT} />);
    await fireEvent.click(screen.getByTestId("doppel-trigger"));
    const popover = await screen.findByTestId("doppel-popover");
    // The popover primitive defaults to `w-72` (288px) with overflow hidden,
    // which would cut the 400px panel — and its menu — off.
    expect(popover.className).toContain("w-auto");
    expect(popover.className).not.toContain("w-72");
    expect(within(popover).getByLabelText("Doppel options")).toBeTruthy();
  });

  it("offers only 'Turn on' while Doppel is off", async () => {
    __setDoppelViewForTests(view({ enabled: false }));
    render(() => <Doppel project={PROJECT} />);
    expect(screen.getByTestId("doppel-dot").dataset.presence).toBe("off");
    await fireEvent.click(screen.getByTestId("doppel-trigger"));
    await fireEvent.click(await screen.findByText("Turn on"));
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
  });

  it("opens from the shared inbox state, with the cursor in the message box", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel project={PROJECT} />);
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
    // What the shortcut does, from the app root.
    openDoppelInbox({ focusComposer: true });
    await screen.findByTestId("doppel-panel");
    expect(document.activeElement).toBe(screen.getByLabelText("Message Doppel"));
    closeDoppelInbox();
    await waitFor(() => expect(screen.queryByTestId("doppel-panel")).toBeNull());
  });

  it("reveals a hidden sidebar to open the inbox", () => {
    setSidebarHidden(true);
    openDoppelInbox();
    expect(sidebarHidden()).toBe(false);
    expect(doppelInbox().open).toBe(true);
  });

  it("closes the inbox when its anchor goes away, so it does not pop up later unasked", () => {
    __setDoppelViewForTests(view());
    const r = render(() => <Doppel project={PROJECT} />);
    openDoppelInbox();
    r.unmount();
    expect(doppelInbox().open).toBe(false);
  });

  it("names the one card that needs you instead of counting it", () => {
    __setDoppelViewForTests(view({ unseen: 1, items: [item({ title: "Fix the red CI" })] }));
    render(() => <Doppel project={PROJECT} />);
    expect(screen.getByTestId("doppel-trigger").textContent).toContain("Fix the red CI");
  });

  it("says in the sidebar when it cannot see some checks", () => {
    __setDoppelViewForTests(view({ blind: { ci: "gh is not signed in", issues: "rate-limited" } }));
    render(() => <Doppel project={PROJECT} />);
    expect(screen.getByTestId("doppel-trigger").textContent).toContain(
      "all quiet · can't see 2 checks",
    );
  });

  it("says in the sidebar when it is holding back for the plan", () => {
    __setDoppelViewForTests(view({ backingOff: true, planUsedPercent: 91 }));
    render(() => <Doppel project={PROJECT} />);
    expect(screen.getByTestId("doppel-trigger").textContent).toContain(
      "all quiet · holding back (plan 91% used)",
    );
  });
});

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

  it("shows what the agent will be told, folded until asked", async () => {
    panel(
      view({
        items: [
          item({ id: "aaaaaa", prompt: "Add a test for retry backoff.\nRun cargo test." }),
          item({ id: "bbbbbb", title: "Same as the prompt", prompt: " Same as the prompt " }),
          item({ id: "cccccc", title: "No prompt", prompt: "" }),
        ],
      }),
    );
    const disclosures = screen.getAllByTestId("doppel-prompt");
    expect(disclosures).toHaveLength(1);
    const toggle = within(disclosures[0]!).getByText("What the agent will be told");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(disclosures[0]!.querySelector("pre")).toBeNull();
    await fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    const block = disclosures[0]!.querySelector("pre")!;
    expect(block.textContent).toBe("Add a test for retry backoff.\nRun cargo test.");
    expect(block.className).toContain("max-h-32");
    expect(block.className).toContain("overflow-auto");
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

  it("cannot start the same fix twice, and reports a failure where it will be seen", async () => {
    let finish: (v: unknown) => void = () => {};
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_plan") return new Promise((resolve) => (finish = resolve));
      return null;
    });
    panel(view({ items: [item()] }));
    const fix = screen.getByText("Fix in a worktree") as HTMLButtonElement;
    await fireEvent.click(fix);
    expect(fix.disabled).toBe(true);
    expect(fix.textContent).toBe("Starting…");
    await fireEvent.click(fix);
    expect(called("doppel_fix_plan")).toHaveLength(1);

    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "worktree_create") throw new Error("branch already exists");
      return null;
    });
    finish({ branch: "doppel/x", prompt: "p", harness: "codex", model: null });
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("branch already exists"),
    );
    expect(called("doppel_dispatch_failed")).toEqual([
      { projectSlug: "p", id: "ab12cd", error: "branch already exists" },
    ]);
    expect(fix.disabled).toBe(false);
  });

  it("starts a fix in the background and says where to find it", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix_plan") {
        return { branch: "doppel/x", prompt: "p", harness: "codex", model: null };
      }
      if (cmd === "worktree_create") return { path: "/wt" };
      if (cmd === "terminal_spawn_background") return "raum-codex-9-9";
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
    expect(called("doppel_item_started")).toEqual([
      { projectSlug: "p", id: "ab12cd", harness: "codex", sessionId: "raum-codex-9-9" },
    ]);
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

  it("changes what Doppel may do, and says it applies everywhere", async () => {
    await setup();
    const settings = screen.getByTestId("doppel-settings");
    expect(settings.textContent).toContain("applies to all projects");
    const group = (name: RegExp) => within(settings).getByRole("radiogroup", { name });
    const checked = (g: HTMLElement) =>
      within(g)
        .getAllByRole("radio")
        .find((r) => r.getAttribute("aria-checked") === "true")!.textContent;
    expect(checked(group(/health checks it proposes/))).toBe("after I allow each");
    expect(checked(group(/Merge Dependabot/))).toBe("never");

    await fireEvent.click(within(group(/Merge Dependabot/)).getByText("patch"));
    expect(called("doppel_configure")[0]).toMatchObject({
      settings: { autoMergeDependabot: "patch", research: "auto", fix: "ask", observe: "ask" },
    });
    // Clicking the choice that is already selected changes nothing.
    await fireEvent.click(within(group(/Merge Dependabot/)).getByText("never"));
    expect(called("doppel_configure")).toHaveLength(1);
  });
});
