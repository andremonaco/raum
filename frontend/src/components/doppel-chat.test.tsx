/**
 * doppel's chat: one conversation for every project, the way a messenger
 * shows one. Everything doppel says is a row in it (messages, cards with
 * what can be done about them in the ⋯ beside the bubble, closed items, the
 * questions it needs answered, the briefing), what still waits for the user
 * is pinned above it, and writing to it (to a project named with `@`)
 * reaches the backend. Every setting lives in Settings → doppel
 * (`settings-modal/doppel-project.test.tsx`).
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

import { DoppelChat } from "./doppel-chat";
import {
  doppelChatProject,
  doppelRailWanted,
  setDoppelRailHost,
  showDoppelProject,
} from "../lib/doppelSpace";
import {
  __resetDoppelForTests,
  doppelClock,
  doppelInbox,
  markDoppelIntroRead,
  openDoppelInbox,
  setDoppelBriefing,
  setDoppelDraft,
} from "../lib/doppel";
import {
  doppelActivityFixture as activity,
  doppelHydrationFixture as hydration,
  doppelItem as item,
  doppelViewFixture as view,
} from "../lib/doppel.testkit";
import type {
  DoppelCheckQuestion,
  DoppelDuty,
  DoppelEffect,
  DoppelMessage,
  DoppelProjectConfig,
  DoppelSource,
  DoppelItem,
  DoppelView,
} from "../lib/doppel";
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

type ChatProps = Parameters<typeof DoppelChat>[0];

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const chat = (v = view(), extra: Partial<ChatProps> = {}) =>
  render(() => <DoppelChat view={v} project={PROJECT} {...extra} />);
/** The chat on a view the test changes later, the way the backend does. */
function live(initial: DoppelView, extra: Partial<ChatProps> = {}) {
  const [shown, setShown] = createSignal(initial);
  render(() => <DoppelChat view={shown()} project={PROJECT} {...extra} />);
  return setShown;
}
/** The kinds of the conversation's rows, top to bottom. */
const rowKinds = () =>
  [...document.querySelectorAll("li[data-kind]")].map((li) => li.getAttribute("data-kind"));
const rowOf = (el: Element) => el.closest("li")!;
const message = (over: Partial<DoppelMessage> & Pick<DoppelMessage, "seq">): DoppelMessage => ({
  atMs: over.seq,
  role: "doppel",
  text: `message ${over.seq}`,
  ...over,
});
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
/** doppel's check question under its first overview, with two checks. */
const checks = (over: Partial<DoppelCheckQuestion> = {}): DoppelCheckQuestion => ({
  id: "q1q1q1",
  askedMs: 1,
  first: true,
  items: [
    {
      key: "p1p1p1",
      kind: "status",
      label: "whether the Fly app `shop-web` is up",
      command: "fly status -a shop-web",
      leftOut: false,
    },
    {
      key: "l1l1l1",
      kind: "lookup_then_status",
      label: "whether the web app `api` is running",
      command:
        "az resource list --name api --resource-type Microsoft.Web/sites --query [].resourceGroup -o tsv then az webapp show --name api --resource-group <resource group> --query state -o tsv",
      leftOut: false,
    },
  ],
  ...over,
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
/** Pick `choice` from the menu `trigger` opens. Kobalte selects a menu item
 *  on Enter (or a primary pointer-up). */
async function choose(trigger: HTMLElement, choice: string): Promise<void> {
  await fireEvent.keyDown(trigger, { key: "Enter" });
  await fireEvent.keyDown(await screen.findByText(choice), { key: "Enter" });
}
/** Collects `raum:open-settings` events while `run` runs. */
async function settingsOpened(run: () => unknown): Promise<unknown[]> {
  const seen: unknown[] = [];
  const on = (ev: Event) => seen.push((ev as CustomEvent).detail);
  window.addEventListener("raum:open-settings", on);
  try {
    await run();
  } finally {
    window.removeEventListener("raum:open-settings", on);
  }
  return seen;
}

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  openUrl.mockClear();
  setDoppelDraft("p", "");
  setDoppelDraft("q", "");
  vi.unstubAllGlobals();
});

/** A controllable IntersectionObserver: nothing is on screen until a test
 *  says so with `reveal` (given the row's element, the one observed). */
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

describe("<DoppelChat> the conversation", () => {
  it("puts everything in one timeline, oldest first, with what waits for an answer last", () => {
    markDoppelIntroRead();
    const t = Date.now() - 3_600_000;
    chat(
      view({
        thread: [
          message({ seq: 1, atMs: t, text: "first look done" }),
          message({ seq: 2, atMs: t + 3 * 60_000, role: "user", text: "thanks" }),
        ],
        items: [item({ createdAtMs: t + 60_000, updatedAtMs: t + 60_000 })],
        closed: [item({ id: "cccccc", title: "Old", status: "done", updatedAtMs: t + 5 * 60_000 })],
        // A check doppel proposes is an item of its question, not a row.
        knowledge: { facts: [], probes: [probe()], lastStudyMs: 0 },
        checkQuestion: checks({ askedMs: t + 4 * 60_000 }),
        sources: [source({ origin: "repo", status: "needs_consent", consentHash: "h" })],
      }),
    );
    // Each card is a job: the open one where it was raised, the closed one
    // where it closed.
    expect(rowKinds()).toEqual(["message", "job", "message", "checks", "job", "consent"]);
  });

  it("the timeline has no probe rows, and the check question sits under its overview", () => {
    markDoppelIntroRead();
    const t = Date.now() - 3_600_000;
    chat(
      view({
        thread: [
          message({ seq: 1, atMs: t, text: "first look done" }),
          message({ seq: 2, atMs: t + 60_000, text: "Here is what I understand." }),
          message({ seq: 3, atMs: t + 2 * 60_000, role: "user", text: "thanks" }),
        ],
        knowledge: {
          facts: [],
          probes: [probe(), probe({ id: "p2p2p2", command: "fly status -a other" })],
          lastStudyMs: 0,
        },
        checkQuestion: checks({ askedMs: t + 60_000 }),
      }),
    );
    expect(rowKinds()).toEqual(["message", "message", "checks", "message"]);
    expect(document.querySelector('li[data-kind="probe"]')).toBeNull();
    expect(screen.queryByTestId("doppel-request")).toBeNull();
  });

  it("separates days, and says the time once under the last message of a run", () => {
    markDoppelIntroRead();
    const d = new Date();
    const yesterday = new Date(d.getFullYear(), d.getMonth(), d.getDate() - 1, 12).getTime();
    const now = Date.now();
    chat(
      view({
        thread: [
          message({ seq: 1, atMs: new Date(2025, 10, 30, 9, 5).getTime(), text: "long ago" }),
          message({ seq: 2, atMs: yesterday, text: "yesterday" }),
          message({ seq: 3, atMs: now - 3000, text: "first" }),
          message({ seq: 4, atMs: now - 2000, text: "second" }),
          message({ seq: 5, atMs: now - 1000, role: "user", text: "thanks" }),
        ],
      }),
    );
    expect(screen.getAllByTestId("doppel-day").map((day) => day.textContent)).toEqual([
      "Sun 30 Nov 2025",
      "Yesterday",
      "Today",
    ]);
    const rows = screen.getAllByTestId("doppel-message").map(rowOf);
    // Two messages a moment apart read as one run: the time is said under
    // the last of them, and under the user's own answer.
    expect(rows[2]!.textContent).toBe("first");
    expect(rows[3]!.textContent).toBe(`second${doppelClock(now - 2000)}`);
    expect(rows[4]!.textContent).toBe(`thanks${doppelClock(now - 1000)}`);
  });

  it("renders messages with roles and inline code, and what doppel says of a card in its job", () => {
    chat(
      view({
        items: [item()],
        thread: [
          message({ seq: 1, role: "user", text: "why does this matter?" }),
          message({ seq: 2, text: "I would run `fly status -a web` to see.", itemId: "ab12cd" }),
          message({ seq: 3, role: "event", text: "Learned: you merge on Fridays" }),
        ],
      }),
    );
    const messages = screen.getAllByTestId("doppel-message");
    expect(messages.map((m) => m.dataset.role)).toEqual(["user", "event"]);
    expect(messages[1]!.textContent).toBe("Learned: you merge on Fridays");
    // What doppel wrote about the card is the card's text now.
    const job = screen.getByTestId("doppel-job");
    expect(within(job).getByTestId("doppel-job-title").textContent).toContain(
      "Cover the retry path with a test",
    );
    const text = within(job).getByTestId("doppel-job-text");
    expect(text.querySelector("code")!.textContent).toBe("fly status -a web");
    expect(text.textContent).not.toContain("`");
  });

  it("puts a card's lines into its job, folded as its steps", async () => {
    chat(
      view({
        items: [item()],
        closed: [item({ id: "cccccc", title: "Closed one", status: "done" })],
        thread: [
          message({ seq: 1, role: "event", text: "New: Cover the retry path", itemId: "ab12cd" }),
          message({ seq: 2, role: "event", text: "New: Closed one", itemId: "cccccc" }),
          // The card is gone from the view: the line is all that is left of it.
          message({ seq: 3, role: "event", text: "New: Long gone", itemId: "zzzzzz" }),
          message({ seq: 4, role: "event", text: "Investigated: reachable", itemId: "ab12cd" }),
        ],
      }),
    );
    expect(screen.getAllByTestId("doppel-message").map((m) => m.textContent)).toEqual([
      "New: Long gone",
    ]);
    const cards = screen.getAllByTestId("doppel-item");
    expect(cards.map((c) => c.dataset.status)).toEqual(["open", "done"]);
    const open = cards[0]!;
    expect(within(open).queryByTestId("doppel-job-steps")).toBeNull();
    const toggle = within(open).getByTestId("doppel-job-steps-toggle");
    expect(toggle.textContent).toBe("2 steps");
    await fireEvent.click(toggle);
    const steps = within(open).getAllByTestId("doppel-job-step");
    expect(steps.map((st) => st.textContent)).toEqual([
      `New: Cover the retry path${doppelClock(1)}`,
      `Investigated: reachable${doppelClock(4)}`,
    ]);
  });

  it("sends a message on Enter and clears the box", async () => {
    chat();
    const box = screen.getByLabelText("Message doppel") as HTMLTextAreaElement;
    await fireEvent.input(box, { target: { value: "stop flagging dependabot PRs" } });
    await fireEvent.keyDown(box, { key: "Enter" });
    expect(called("doppel_send")).toEqual([
      { projectSlug: "p", text: "stop flagging dependabot PRs", scope: "project", replyTo: null },
    ]);
    await waitFor(() => expect(box.value).toBe(""));
  });

  it("does not send on Shift+Enter or when empty", async () => {
    chat();
    const box = screen.getByLabelText("Message doppel");
    const send = screen.getByLabelText("Send") as HTMLButtonElement;
    expect(send.disabled).toBe(true);
    await fireEvent.keyDown(box, { key: "Enter" });
    await fireEvent.input(box, { target: { value: "   " } });
    expect(send.disabled).toBe(true);
    await fireEvent.input(box, { target: { value: "line one" } });
    expect(send.disabled).toBe(false);
    await fireEvent.keyDown(box, { key: "Enter", shiftKey: true });
    expect(called("doppel_send")).toHaveLength(0);
  });

  it("shows what was sent at once, with doppel typing, until the thread has it", async () => {
    let answer: () => void = () => {};
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_send" ? new Promise<void>((r) => (answer = r)) : null,
    );
    const thread = [message({ seq: 1, atMs: Date.now() - 60_000, text: "hello" })];
    const setView = live(view({ thread }));
    const box = screen.getByLabelText("Message doppel") as HTMLTextAreaElement;
    await fireEvent.input(box, { target: { value: "why `retry`?" } });
    await fireEvent.keyDown(box, { key: "Enter" });

    const out = screen.getByTestId("doppel-outgoing");
    expect(out.textContent).toBe("why retry?");
    expect(out.querySelector("code")!.textContent).toBe("retry");
    expect(box.value).toBe("");
    expect(screen.getByTestId("doppel-thread-busy").textContent).toBe("answering…");
    // Nothing more goes out while doppel answers.
    await fireEvent.input(box, { target: { value: "and also" } });
    expect((screen.getByLabelText("Send") as HTMLButtonElement).disabled).toBe(true);
    await fireEvent.keyDown(box, { key: "Enter" });
    expect(called("doppel_send")).toHaveLength(1);

    // The thread has it now: the copy shown at once steps aside.
    setView(
      view({
        thread: [...thread, message({ seq: 2, atMs: Date.now(), role: "user", text: "why?" })],
      }),
    );
    expect(screen.queryByTestId("doppel-outgoing")).toBeNull();
    expect(screen.getAllByTestId("doppel-message").map((m) => m.dataset.role)).toEqual([
      "doppel",
      "user",
    ]);
    expect(screen.getByTestId("doppel-thread-busy")).toBeTruthy();
    answer();
    await waitFor(() => expect(screen.queryByTestId("doppel-thread-busy")).toBeNull());
    // What was typed meanwhile is still there.
    expect(box.value).toBe("and also");
  });

  it("gives the message back and says why when doppel could not take it", async () => {
    let refuse: (reason: string) => void = () => {};
    invoke.mockImplementation((cmd: unknown) =>
      cmd === "doppel_send" ? new Promise((_, reject) => (refuse = reject)) : Promise.resolve(null),
    );
    chat();
    const box = screen.getByLabelText("Message doppel") as HTMLTextAreaElement;
    await fireEvent.input(box, { target: { value: "hello" } });
    await fireEvent.click(screen.getByLabelText("Send"));
    expect(screen.getByTestId("doppel-outgoing").textContent).toBe("hello");
    refuse("no_harness");
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("no harness"),
    );
    expect(screen.queryByTestId("doppel-outgoing")).toBeNull();
    expect(screen.queryByTestId("doppel-thread-busy")).toBeNull();
    expect(box.value).toBe("hello");
    await fireEvent.click(screen.getByLabelText("Dismiss"));
    expect(screen.queryByTestId("doppel-hint")).toBeNull();
  });

  it("a message that could not be saved comes back to the composer with the reason", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_send") throw "not_saved";
      return null;
    });
    chat(view({ thread: [message({ seq: 3, text: "Shall I look into it?" })] }));
    await choose(screen.getByTestId("doppel-message-menu"), "Reply");
    const box = screen.getByLabelText("Message doppel") as HTMLTextAreaElement;
    await fireEvent.input(box, { target: { value: "yes please" } });
    await fireEvent.keyDown(box, { key: "Enter" });
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "your message could not be saved, so nothing was sent",
      ),
    );
    expect(called("doppel_send")).toEqual([
      { projectSlug: "p", text: "yes please", scope: "project", replyTo: { seq: 3 } },
    ]);
    // Back as it was: the text, and still as the answer it was.
    expect(box.value).toBe("yes please");
    expect(screen.getByTestId("doppel-replying").textContent).toContain("Shall I look into it?");
  });

  it("does not lose a half-written message when the chat closes", async () => {
    const first = chat();
    await fireEvent.input(screen.getByLabelText("Message doppel"), {
      target: { value: "half a thought" },
    });
    first.unmount();
    chat();
    expect((screen.getByLabelText("Message doppel") as HTMLTextAreaElement).value).toBe(
      "half a thought",
    );
  });

  it("puts the cursor in the message box when opened by the shortcut", () => {
    chat(view(), { focusComposer: true });
    expect(document.activeElement).toBe(screen.getByLabelText("Message doppel"));
  });

  it("says how to begin while the conversation is empty", () => {
    markDoppelIntroRead();
    chat();
    expect(screen.getByTestId("doppel-empty-chat").textContent).toContain(
      "Ask doppel to look into something",
    );
    cleanup();
    chat(view({ thread: [message({ seq: 1, text: "hello" })] }));
    expect(screen.queryByTestId("doppel-empty-chat")).toBeNull();
  });

  it("says in the thread what doppel is doing, and wears it in the header", () => {
    const thread = [message({ seq: 1, text: "hello" })];
    chat(
      view({
        unseen: 1,
        thread,
        activity: [activity("studying", { detail: "reading 31 chats" })],
      }),
    );
    expect(screen.getByTestId("doppel-thread-busy").textContent).toBe(
      "studying the project — reading 31 chats…",
    );
    expect(screen.getByTestId("doppel-status").textContent).toBe(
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
    chat(view({ thread, running: true }));
    expect(screen.getByTestId("doppel-thread-busy").textContent).toBe("checking…");
    cleanup();
    chat(view({ thread }));
    expect(screen.queryByTestId("doppel-thread-busy")).toBeNull();
  });
});

describe("<DoppelChat> cards", () => {
  /** The ⋯ menu of a card, opened; its items. */
  const menuOf = async (title: string) => {
    await fireEvent.keyDown(screen.getByLabelText(`Actions for: ${title}`), { key: "Enter" });
    await screen.findAllByRole("menuitem");
    return screen.getAllByRole("menuitem");
  };
  /** What an action item is called (its cost or note is said beside it). */
  const named = (el: Element) => el.querySelector("span")?.textContent ?? el.textContent;
  const actionItems = () =>
    within(screen.getByTestId("doppel-actions"))
      .queryAllByRole("menuitem")
      .filter((el) => el.hasAttribute("title"));
  const closeMenu = () =>
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });

  it("labels cards by state and says who works on them", () => {
    chat(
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
    // Where each stands, beside its title.
    const states = cards.map((c) => within(c).getByTestId("doppel-job-state"));
    expect(states.map((st) => st.dataset.state)).toEqual([
      "needs",
      "working",
      "working",
      "working",
    ]);
    expect(states.map((st) => st.textContent)).toEqual([
      "Needs you",
      "Working",
      "Working",
      "Working",
    ]);
    expect(within(cards[1]!).getByTestId("doppel-working").textContent).toBe(
      "Codex is working on it",
    );
    expect(within(cards[2]!).getByTestId("doppel-working").textContent).toBe(
      "session finished — checking the result",
    );
    expect(within(cards[3]!).getByTestId("doppel-working").textContent).toBe("being investigated");
    expect(within(cards[0]!).queryByTestId("doppel-working")).toBeNull();
  });

  it("offers work only on open cards, and not twice what is under way", async () => {
    chat(
      view({
        researching: ["dddddd"],
        items: [
          item({ id: "aaaaaa", title: "Open one" }),
          item({ id: "bbbbbb", title: "Claimed one", status: "claimed", claimedBy: "s1" }),
          item({ id: "dddddd", title: "Researched one", kind: "risk" }),
        ],
      }),
    );
    await menuOf("Open one");
    expect(actionItems().map(named)).toEqual([
      "Start a session here",
      "Investigate",
      "Fix in a worktree",
    ]);
    await closeMenu();
    // A claimed card can be shown or put back, not started again.
    const claimed = (await menuOf("Claimed one")).map((el) => el.textContent);
    expect(actionItems()).toHaveLength(0);
    expect(claimed).toContain("Show the session");
    expect(claimed).toContain("Put back as open");
    await closeMenu();
    // One under investigation cannot be sent off to investigate again.
    await menuOf("Researched one");
    const investigating = actionItems().find((el) => named(el) === "Investigating…")!;
    expect(investigating.getAttribute("aria-disabled")).toBe("true");
  });

  it("recommends one action, says what each costs, and explains them", async () => {
    chat(view({ items: [item()], strongRunsToday: 2 }));
    await menuOf("Cover the retry path with a test");
    const items = actionItems();
    const primary = items.filter((el) => el.dataset.primary === "true");
    expect(primary.map(named)).toEqual(["Start a session here"]);
    expect(items.map((el) => el.textContent)).toEqual([
      "Start a session hereopens a pane",
      "Investigateread-only",
      "Fix in a worktreenew worktree · opens PR",
    ]);
    expect(items[1]!.getAttribute("title")).toContain("2 of 6 used today");
    expect(items[2]!.getAttribute("title")).toContain("pull request");
  });

  it("asks whether to fix what a look wanted fixed, one card at a time", async () => {
    const wanted = (over: Partial<DoppelItem> = {}) =>
      view({
        items: [
          item({ id: "aaaaaa", title: "Wants a fix", recommended: "fix", ...over }),
          item({ id: "bbbbbb", title: "Wants one too", recommended: "fix" }),
          item({ id: "cccccc", title: "Just a card" }),
        ],
      });
    chat(wanted());
    const cards = () => screen.getAllByTestId("doppel-item");
    const answers = (card: HTMLElement) =>
      within(card)
        .queryAllByRole("button")
        .filter((b) => b.classList.contains("doppel-chip"))
        .map((b) => b.textContent);
    expect(answers(cards()[0]!)).toEqual(["Fix it", "Not now"]);
    expect(answers(cards()[1]!)).toEqual(["Fix it", "Not now"]);
    expect(answers(cards()[2]!)).toEqual([]);
    // Each answer is for its own card.
    fireEvent.click(within(cards()[1]!).getByText("Not now"));
    await waitFor(() =>
      expect(called("doppel_fix_not_now")).toEqual([{ projectSlug: "p", id: "bbbbbb" }]),
    );
    fireEvent.click(within(cards()[0]!).getByText("Fix it"));
    await waitFor(() => expect(called("doppel_fix")).toEqual([{ projectSlug: "p", id: "aaaaaa" }]));
    // Said "Not now": it neither asks nor recommends again; the menu still fixes.
    cleanup();
    chat(wanted({ fixNotNow: true }));
    expect(answers(cards()[0]!)).toEqual([]);
    expect(within(cards()[0]!).queryByTestId("doppel-fix-question")).toBeNull();
    expect(within(cards()[0]!).queryByTestId("doppel-recommends")).toBeNull();
    await menuOf("Wants a fix");
    expect(named(actionItems()[0]!)).toBe("Fix in a worktree");
    await closeMenu();
    // An agent raum cannot keep from pushing: the question says so.
    cleanup();
    chat({ ...wanted(), fixAsksBeforePush: false });
    expect(within(cards()[0]!).getByTestId("doppel-fix-question").textContent).toBe(
      "Should I fix this? Claude works on it in a new worktree, as a session of your own: it can push and open the pull request itself.",
    );
  });

  it("leads with what a look asked a stronger agent for, and says so", async () => {
    chat(
      view({
        items: [
          item({ id: "aaaaaa", title: "Wants a fix", kind: "next", recommended: "fix" }),
          item({ id: "bbbbbb", title: "Wants a look", recommended: "research" }),
        ],
      }),
    );
    const cards = screen.getAllByTestId("doppel-item");
    // A fix it wants is a question, with what a yes does.
    expect(within(cards[0]!).queryByTestId("doppel-recommends")).toBeNull();
    expect(within(cards[0]!).getByTestId("doppel-fix-question").textContent).toBe(
      "Should I fix this? Claude works on it in a new worktree and commits there. I ask again before anything is pushed.",
    );
    expect(within(cards[1]!).getByTestId("doppel-recommends").textContent).toBe(
      "doppel recommends investigating this",
    );
    await menuOf("Wants a fix");
    expect(named(actionItems()[0]!)).toBe("Fix in a worktree");
    expect(actionItems()[0]!.dataset.primary).toBe("true");
    await closeMenu();
    await menuOf("Wants a look");
    expect(named(actionItems()[0]!)).toBe("Investigate");
    expect(actionItems()[0]!.dataset.primary).toBe("true");
    // Switched off since: no recommendation, the card falls back.
    cleanup();
    chat(
      view({ items: [item({ recommended: "fix" })], settings: { ...view().settings, fix: "off" } }),
    );
    expect(screen.queryByTestId("doppel-recommends")).toBeNull();
    await menuOf("Cover the retry path with a test");
    expect(actionItems().map(named)).toEqual(["Start a session here", "Investigate"]);
    expect(actionItems()[0]!.dataset.primary).toBe("true");
  });

  it("picks the recommendation from what is known about the card", async () => {
    chat(
      view({
        items: [
          item({ id: "aaaaaa", title: "Researched", research: "It is reachable." }),
          item({ id: "bbbbbb", title: "A risk", kind: "risk" }),
          item({ id: "cccccc", title: "A next step", kind: "next" }),
        ],
      }),
    );
    const primary: (string | null | undefined)[] = [];
    for (const title of ["Researched", "A risk", "A next step"]) {
      await menuOf(title);
      primary.push(named(actionItems().find((el) => el.dataset.primary === "true")!));
      await closeMenu();
    }
    expect(primary).toEqual(["Fix in a worktree", "Investigate", "Start a session here"]);
  });

  it("asks for an investigation, and offers nothing that is switched off", async () => {
    chat(view({ items: [item()] }));
    await choose(
      screen.getByLabelText("Actions for: Cover the retry path with a test"),
      "Investigate",
    );
    await waitFor(() =>
      expect(called("doppel_research")).toEqual([{ projectSlug: "p", id: "ab12cd" }]),
    );
    cleanup();
    chat(view({ items: [item()], settings: { ...view().settings, research: "off", fix: "off" } }));
    await menuOf("Cover the retry path with a test");
    expect(actionItems().map(named)).toEqual(["Start a session here"]);
    // A risk whose investigation is switched off recommends what is left.
    cleanup();
    chat(
      view({ items: [item({ kind: "risk" })], settings: { ...view().settings, research: "off" } }),
    );
    await menuOf("Cover the retry path with a test");
    expect(named(actionItems().find((el) => el.dataset.primary === "true")!)).toBe(
      "Start a session here",
    );
  });

  it("starts a session in place with the claim marker, and gets out of its way", async () => {
    openDoppelInbox();
    chat(view({ items: [item()] }));
    const spawned: { initialPrompt?: string; worktreeId?: string }[] = [];
    const onSpawn = (ev: Event) => spawned.push((ev as CustomEvent).detail);
    window.addEventListener("raum:spawn-requested", onSpawn);
    try {
      await choose(
        screen.getByLabelText("Actions for: Cover the retry path with a test"),
        "Start a session here",
      );
    } finally {
      window.removeEventListener("raum:spawn-requested", onSpawn);
    }
    expect(spawned[0]).toMatchObject({ kind: "claude-code", worktreeId: "/repo" });
    expect(spawned[0]!.initialPrompt).toContain("(doppel:ab12cd)");
    await waitFor(() => expect(called("doppel_item_started")).toHaveLength(1));
    // The session opened in front of the user: the chat closes.
    await waitFor(() => expect(doppelInbox().open).toBe(false));
  });

  it("says why a session could not be recorded, and lets the card be started again", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_item_started") throw "ledger write failed";
      return null;
    });
    chat(view({ items: [item()] }));
    await choose(
      screen.getByLabelText("Actions for: Cover the retry path with a test"),
      "Start a session here",
    );
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("ledger write failed"),
    );
    await menuOf("Cover the retry path with a test");
    const start = actionItems().find((el) => named(el) === "Start a session here")!;
    expect(start.getAttribute("aria-disabled")).not.toBe("true");
  });

  it("cannot start the same fix twice, and says why one failed", async () => {
    let fail: (e: unknown) => void = () => {};
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_fix") return new Promise((_, reject) => (fail = reject));
      return null;
    });
    chat(view({ items: [item()] }));
    const actions = "Actions for: Cover the retry path with a test";
    await choose(screen.getByLabelText(actions), "Fix in a worktree");
    expect(called("doppel_fix")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
    expect(screen.getByTestId("doppel-hint").textContent).toContain("Creating a worktree");
    // While it starts, neither it nor the card's other way to start work is offered.
    await menuOf("Cover the retry path with a test");
    const held = () =>
      actionItems()
        .filter((el) => el.getAttribute("aria-disabled") === "true")
        .map(named);
    expect(held()).toEqual(["Start a session here", "Fix in a worktree"]);
    await closeMenu();

    fail("branch already exists");
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("branch already exists"),
    );
    // The backend reports a failed dispatch in the thread itself.
    expect(called("doppel_dispatch_failed")).toHaveLength(0);
    await menuOf("Cover the retry path with a test");
    expect(held()).toEqual([]);
    expect(called("doppel_fix")).toHaveLength(1);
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
    try {
      chat(view({ items: [item()] }));
      await choose(
        screen.getByLabelText("Actions for: Cover the retry path with a test"),
        "Fix in a worktree",
      );
      await waitFor(() =>
        expect(screen.getByTestId("doppel-hint").textContent).toContain(
          "Started in the background",
        ),
      );
    } finally {
      window.removeEventListener("raum:spawn-requested", onSpawn);
    }
    expect(spawned).toHaveLength(0);
    expect(called("doppel_fix")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
    expect(called("doppel_item_started")).toHaveLength(0);
  });

  it("says a fix raised from outside text is never started on its own", async () => {
    chat(view({ items: [item({ research: "Yes.", outsideInput: true })] }));
    await menuOf("Cover the retry path with a test");
    const fix = actionItems().find((el) => named(el) === "Fix in a worktree")!;
    expect(fix.textContent).toBe("Fix in a worktreenever started automatically");
    expect(fix.getAttribute("title")).toContain(
      "Never started automatically: this came from text written outside the project.",
    );
  });

  it("keeps the details folded until asked: evidence with a working link, and the report", async () => {
    chat(
      view({
        items: [
          item({
            evidence: ["src/retry.rs:40", "https://example.com/changelog (0.6 adds retries)"],
            research: "Reachable via src/merge.ts:8.",
            note: "Seen twice this week.",
          }),
        ],
      }),
    );
    // Why it matters is always said; the rest waits behind "Details".
    expect(screen.getByText("The agent said it did not run the e2e suite.")).toBeTruthy();
    expect(screen.queryByText("src/retry.rs:40")).toBeNull();
    expect(screen.queryByTestId("doppel-details")).toBeNull();
    const toggle = screen.getByLabelText("Show details of: Cover the retry path with a test");
    expect(toggle.textContent).toBe("Details");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");

    await fireEvent.click(toggle);
    expect(toggle.textContent).toBe("Fewer details");
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(toggle.getAttribute("aria-label")).toBe(
      "Hide details of: Cover the retry path with a test",
    );
    const details = screen.getByTestId("doppel-details");
    // What it is and where in the work, then the rest.
    expect(within(details).getByTestId("doppel-card-kind").textContent).toBe(
      "Loose end in build, investigated",
    );
    expect(details.textContent).toContain("Seen twice this week.");
    expect(within(details).getByText("src/retry.rs:40").tagName).toBe("LI");
    expect(within(details).getByTestId("doppel-research").textContent).toBe(
      "Reachable via src/merge.ts:8.",
    );
    await fireEvent.click(
      within(details).getByText("https://example.com/changelog (0.6 adds retries)"),
    );
    expect(openUrl).toHaveBeenCalledWith("https://example.com/changelog");

    await fireEvent.click(toggle);
    expect(screen.queryByTestId("doppel-details")).toBeNull();
  });

  it("shows the exact prompt the fix agent will be told, fetched when the fold opens", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_fix_prompt"
        ? "Fix the retry backoff.\nRun the checks, then open a pull request.\n(doppel:ab12cd)"
        : null,
    );
    chat(view({ items: [item()] }));
    await fireEvent.click(screen.getByLabelText(/^Show details of:/));
    const fold = screen.getByTestId("doppel-prompt");
    const toggle = within(fold).getByText("What the agent will be told").closest("button")!;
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
    // A long prompt scrolls inside its box instead of pushing the chat away.
    expect(fold.querySelector("pre")!.className).toContain("overflow-auto");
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
    chat(view({ items: [item()] }));
    await fireEvent.click(screen.getByLabelText(/^Show details of:/));
    await fireEvent.click(screen.getByText("What the agent will be told"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-prompt-error").textContent).toBe(
        "Could not load it: item is not open",
      ),
    );
  });

  it("shows what a started session is told when no fix is on offer", async () => {
    chat(view({ items: [item()], settings: { ...view().settings, fix: "off" } }));
    await fireEvent.click(screen.getByLabelText(/^Show details of:/));
    await fireEvent.click(screen.getByText("What the agent will be told"));
    const fold = screen.getByTestId("doppel-prompt");
    expect(fold.textContent).toContain("When you start a session here:");
    expect(fold.querySelector("pre")!.textContent).toContain("(doppel:ab12cd)");
    expect(called("doppel_fix_prompt")).toHaveLength(0);
  });

  it("card menu shows Mark done, Remind me tomorrow, Dismiss, and Dismiss — it's wrong until G4", async () => {
    chat(view({ items: [item()] }));
    const more = () => screen.getByLabelText("Actions for: Cover the retry path with a test");
    const labels = (await menuOf("Cover the retry path with a test")).map((i) => i.textContent);
    expect(labels.slice(-4)).toEqual([
      "Mark done",
      "Remind me tomorrow",
      "Dismiss",
      "Dismiss — it's wrong",
    ]);
    await fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await choose(more(), "Mark done");
    await choose(more(), "Remind me tomorrow");
    await choose(more(), "Dismiss");
    await choose(more(), "Dismiss — it's wrong");
    expect(called("doppel_item_dismiss")).toEqual([
      { projectSlug: "p", id: "ab12cd", reason: "already_done" },
      { projectSlug: "p", id: "ab12cd", reason: "not_wanted" },
      { projectSlug: "p", id: "ab12cd", reason: "wrong" },
    ]);
    expect(called("doppel_item_snooze")).toEqual([{ projectSlug: "p", id: "ab12cd", hours: 24 }]);
  });

  it("turns a dismissed card into a closed line in place, which restores it", async () => {
    const setView = live(view({ items: [item()] }));
    const row = rowOf(screen.getByTestId("doppel-item"));
    await choose(screen.getByLabelText("Actions for: Cover the retry path with a test"), "Dismiss");
    // The backend closed it.
    setView(view({ closed: [item({ status: "dismissed", dismissReason: "not_wanted" })] }));
    const card = screen.getByTestId("doppel-item");
    expect(card.dataset.status).toBe("dismissed");
    expect(within(card).getByTestId("doppel-job-state").textContent).toBe("Dismissed");
    expect(within(card).getByTestId("doppel-closed-item").textContent).toBe("dismissed");
    // The same entry, changed in place.
    expect(rowOf(card)).toBe(row);
    await fireEvent.click(within(card).getByLabelText("Restore: Cover the retry path with a test"));
    expect(called("doppel_item_restore")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
  });

  it("says so when dismissing a card fails, and leaves it open", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_item_dismiss") throw "ledger write failed";
      return null;
    });
    chat(view({ items: [item()] }));
    await choose(screen.getByLabelText("Actions for: Cover the retry path with a test"), "Dismiss");
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Could not dismiss it: ledger write failed",
      ),
    );
    expect(screen.getAllByTestId("doppel-item")).toHaveLength(1);
  });

  it("offers to bring a background session forward, says when it is gone, or puts it back", async () => {
    chat(
      view({
        items: [
          item({ status: "claimed", claimedBy: "raum-codex-9-9", claimedHarness: "codex" }),
          item({ id: "bbbbbb", title: "Unbound", status: "claimed" }),
        ],
      }),
    );
    // Only a card that knows its session can show it.
    const unbound = (await menuOf("Unbound")).map((el) => el.textContent);
    expect(unbound).not.toContain("Show the session");
    await closeMenu();
    const bound = "Actions for: Cover the retry path with a test";
    await choose(screen.getByLabelText(bound), "Show the session");
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "That session is no longer running.",
      ),
    );
    await choose(screen.getByLabelText(bound), "Put back as open");
    expect(called("doppel_item_restore")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
  });

  it("shows where a fix went: its pull request, with failing checks the only colour", async () => {
    const pr = { number: 412, url: "https://github.com/o/r/pull/412" };
    chat(
      view({
        items: [
          item({ id: "aaaaaa", status: "claimed", pr: { ...pr, state: "open", checks: "red" } }),
          item({ id: "bbbbbb", status: "landed", pr: { ...pr, state: "open", checks: "green" } }),
          item({ id: "cccccc", status: "landed", pr: { ...pr, state: "merged", checks: "green" } }),
        ],
        closed: [
          item({ id: "dddddd", status: "done", pr: { ...pr, state: "merged", checks: "green" } }),
          item({
            id: "eeeeee",
            status: "done",
            pr: {
              number: 42,
              url: "https://github.com/o/r/pull/42",
              state: "open",
              checks: "pending",
            },
          }),
        ],
      }),
    );
    // Each job carries its pull request as its receipt: number, title once
    // GitHub said it, size, and where it is.
    const receipts = screen.getAllByTestId("doppel-pr");
    expect(receipts.map((l) => l.textContent)).toEqual([
      "#412Pull requestchecks failing",
      "#412Pull requestchecks passing",
      "#412Pull requestmerged",
      "#412Pull requestmerged",
      "#42Pull requestchecks running",
    ]);
    expect(receipts[0]!.querySelector(".text-destructive")!.textContent).toBe("checks failing");
    expect(receipts[1]!.querySelector(".text-destructive")).toBeNull();
    expect(receipts[1]!.querySelector(".text-success")!.textContent).toBe("checks passing");
    await fireEvent.click(receipts[0]!);
    expect(openUrl).toHaveBeenCalledWith("https://github.com/o/r/pull/412");
    await fireEvent.click(receipts[4]!);
    expect(openUrl).toHaveBeenLastCalledWith("https://github.com/o/r/pull/42");
    // A merged fix is done.
    const done = screen.getAllByTestId("doppel-item").find((c) => c.dataset.status === "done")!;
    expect(within(done).getByTestId("doppel-job-state").textContent).toBe("Done");
  });

  it("names the branch a fix runs on and whether doppel started it by itself", () => {
    chat(
      view({
        items: [
          item({
            status: "claimed",
            claimedBy: "raum-codex-1",
            claimedHarness: "codex",
            dispatched: true,
            fixBranch: "doppel/retry-test-1a2b",
            dispatchAuto: true,
          }),
        ],
      }),
    );
    expect(screen.getByTestId("doppel-working").textContent).toBe(
      "Codex is working on it · on doppel/retry-test-1a2b · started on its own",
    );
  });

  it("reminds on the card that the last fix could not start", () => {
    chat(view({ items: [item({ fixFailedAtMs: Date.now() - 5 * 60_000 })] }));
    expect(screen.getByTestId("doppel-fix-failed").textContent).toBe(
      "The last fix could not start (5m ago); see above for why.",
    );
  });
});

describe("<DoppelChat> what was closed", () => {
  it("keeps what was closed as its job where it was closed, each restorable", async () => {
    chat(
      view({
        closed: [
          item({ id: "aaaaaa", status: "done", note: "merged", title: "Old gap" }),
          item({ id: "bbbbbb", status: "dismissed", dismissReason: "wrong", title: "Bad call" }),
          item({ id: "cccccc", status: "snoozed", title: "Later" }),
        ],
      }),
    );
    const cards = screen.getAllByTestId("doppel-item");
    expect(cards.map((c) => within(c).getByTestId("doppel-job-state").textContent)).toEqual([
      "Done",
      "Dismissed",
      "Snoozed",
    ]);
    // What the user put away says how, in a quiet line.
    expect(screen.getAllByTestId("doppel-closed-item").map((l) => l.textContent)).toEqual([
      "dismissed as wrong",
      "snoozed",
    ]);
    // Nothing closed waits for the user.
    expect(screen.queryByTestId("doppel-pinned")).toBeNull();
    await fireEvent.click(screen.getByLabelText("Restore: Bad call"));
    expect(called("doppel_item_restore")).toEqual([{ projectSlug: "p", id: "bbbbbb" }]);
  });

  it("says so when an item could not be restored", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_item_restore") throw "ledger is locked";
      return null;
    });
    chat(view({ closed: [item({ status: "done", title: "Old gap" })] }));
    await fireEvent.click(screen.getByLabelText("Restore: Old gap"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Could not restore it: ledger is locked",
      ),
    );
  });
});

describe("<DoppelChat> what waits for you", () => {
  it("pins what waits for an answer above the conversation, and brings each into view in turn", async () => {
    const scrolled: Element[] = [];
    const original = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this);
    };
    try {
      const t = Date.now() - 3_600_000;
      chat(
        view({
          items: [
            item({ id: "aaaaaa", title: "First", createdAtMs: t }),
            item({ id: "bbbbbb", title: "Taken", status: "claimed", createdAtMs: t + 1 }),
            item({ id: "cccccc", title: "Second", createdAtMs: t + 2 }),
          ],
          knowledge: { facts: [], probes: [probe()], lastStudyMs: 0 },
          checkQuestion: checks({ askedMs: t + 3 }),
        }),
      );
      const bar = screen.getByTestId("doppel-pinned");
      // What someone is already working on does not wait for the user, and
      // the checks of one question wait as one.
      expect(bar.textContent).toBe("3need youFirst");
      const rows = [
        ...screen.getAllByTestId("doppel-item").filter((c) => c.dataset.status === "open"),
        screen.getByTestId("doppel-checks"),
      ].map(rowOf);
      await fireEvent.click(bar);
      expect(scrolled).toEqual([rows[0]]);
      expect(bar.textContent).toBe("3need youSecond");
      await fireEvent.click(bar);
      expect(bar.textContent).toBe("3need youMay I run these 2 read-only checks?");
      await fireEvent.click(bar);
      expect(scrolled).toEqual(rows);
      // And round again.
      expect(bar.textContent).toBe("3need youFirst");
    } finally {
      Element.prototype.scrollIntoView = original;
    }
  });

  it("says “needs you” for one, and is gone once nothing waits", () => {
    const setView = live(view({ items: [item()] }));
    expect(screen.getByTestId("doppel-pinned").textContent).toBe(
      "1needs youCover the retry path with a test",
    );
    setView(view({ items: [item({ status: "claimed" })] }));
    expect(screen.queryByTestId("doppel-pinned")).toBeNull();
  });

  it("checks bubble lists every item with Allow and Not these", async () => {
    chat(view({ checkQuestion: checks() }));
    const ask = screen.getByTestId("doppel-checks");
    expect(ask.textContent).toContain(
      "May I run these 2 read-only checks? They run on this computer with your own login, about every 30 minutes, and I only speak up when something changes.",
    );
    expect(ask.textContent).not.toContain("I found more I could check.");
    const items = within(ask).getAllByTestId("doppel-check-item");
    expect(items.map((i) => i.textContent)).toEqual([
      "whether the Fly app shop-web is up: fly status -a shop-web",
      "whether the web app api is running, after finding its resource group once: az resource list --name api --resource-type Microsoft.Web/sites --query [].resourceGroup -o tsv, then az webapp show --name api --resource-group <resource group> --query state -o tsv",
    ]);
    expect(screen.queryByTestId("doppel-empty")).toBeNull();

    const choices = within(ask).getByTestId("doppel-choices");
    const buttons = within(choices).getAllByRole("button");
    expect(buttons.map((b) => b.textContent)).toEqual(["Allow", "Not these"]);
    expect(buttons[0]!.hasAttribute("data-primary")).toBe(true);
    await fireEvent.click(buttons[0]!);
    await fireEvent.click(buttons[1]!);
    expect(called("doppel_checks_answer")).toEqual([
      { projectSlug: "p", questionId: "q1q1q1", allow: true },
      { projectSlug: "p", questionId: "q1q1q1", allow: false },
    ]);
    // Nothing is allowed one by one from the chat.
    expect(called("doppel_probe_set")).toEqual([]);
  });

  it("asks for more checks later in its own words, and for one check in the singular", () => {
    chat(
      view({
        checkQuestion: checks({
          first: false,
          items: [
            {
              key: "e1e1e1",
              kind: "errors",
              label: "errors of the Fly app `shop-web`",
              command: "fly logs -a shop-web --no-tail",
              note: "error lines go to the model, redacted",
              leftOut: false,
            },
          ],
        }),
      }),
    );
    const ask = screen.getByTestId("doppel-checks");
    expect(ask.textContent).toContain(
      "I found more I could check. May I run this read-only check? They run",
    );
    expect(within(ask).getByTestId("doppel-check-item").textContent).toBe(
      "errors of the Fly app shop-web (error lines go to the model, redacted)",
    );
  });

  it("leave out in the menu calls leaveOutDoppelCheck and strikes the item", async () => {
    const setView = live(view({ checkQuestion: checks() }));
    const ask = screen.getByTestId("doppel-checks");
    const menu = within(rowOf(ask)).getByTestId("doppel-message-menu");
    expect(menu).toHaveAttribute("aria-label", "Leave out a check");
    await choose(menu, "Leave out: whether the Fly app shop-web is up");
    expect(called("doppel_check_leave_out")).toEqual([
      { projectSlug: "p", questionId: "q1q1q1", key: "p1p1p1" },
    ]);
    // The backend says so: the item stays in the list, struck through, and
    // the question counts what is left.
    const left = checks();
    left.items[0] = { ...left.items[0]!, leftOut: true };
    setView(view({ checkQuestion: left }));
    const items = within(screen.getByTestId("doppel-checks")).getAllByTestId("doppel-check-item");
    expect(items[0]!.hasAttribute("data-left-out")).toBe(true);
    expect(items[0]!.className).toContain("line-through");
    expect(items[1]!.hasAttribute("data-left-out")).toBe(false);
    expect(screen.getByTestId("doppel-checks").textContent).toContain(
      "May I run this read-only check?",
    );
  });

  it("says so when the checks could not be allowed", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_checks_answer") throw "ledger write failed";
      return null;
    });
    chat(view({ checkQuestion: checks() }));
    await fireEvent.click(screen.getByLabelText("Allow: the read-only checks"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Could not allow them: ledger write failed",
      ),
    );
  });

  it("asks before running a watch or routine from the repository, with the exact text", async () => {
    chat(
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
    expect(asks[0]!.textContent).toContain("The repository asks me to run this check:");
    expect(asks[0]!.textContent).toContain("ls migrations");
    expect(asks[0]!.textContent).toContain("never runs until you allow it");
    expect(asks[1]!.textContent).toContain("The repository asks me to follow this routine:");
    expect(asks[1]!.textContent).toContain("Summarise what changed in the API this week.");
    expect(asks[1]!.textContent).toContain("every Monday at 09:00");
    // It blocks, so it is the last thing said: what the chat opens on.
    const card = screen.getByTestId("doppel-item");
    expect(card.compareDocumentPosition(asks[0]!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // A card is no question: it keeps its ⋯ menu and has no answer buttons.
    expect(within(rowOf(card)).getByTestId("doppel-message-menu")).toHaveAttribute(
      "aria-label",
      "Actions for: Cover the retry path with a test",
    );
    expect(within(rowOf(card)).queryByTestId("doppel-choices")).toBeNull();
    expect(screen.getByTestId("doppel-pinned").textContent).toContain("3need you");
    for (const ask of asks) {
      expect(within(ask).queryByTestId("doppel-message-menu")).toBeNull();
      expect(
        within(within(ask).getByTestId("doppel-choices"))
          .getAllByRole("button")
          .map((b) => b.textContent),
      ).toEqual(["Allow", "Not this one"]);
    }
    await fireEvent.click(within(asks[0]!).getByLabelText("Allow: migrations"));
    await fireEvent.click(within(asks[1]!).getByLabelText("Not this one: weekly review"));
    expect(called("doppel_source_consent")).toEqual([
      { projectSlug: "p", id: "custom.migrations", consentHash: "watch-definition", allow: true },
      { projectSlug: "p", id: "routine.weekly", consentHash: "routine-definition", allow: false },
    ]);
  });

  it("is not an empty conversation while something waits for consent", () => {
    chat(view({ sources: [source({ origin: "repo", status: "needs_consent" })] }));
    expect(screen.queryByTestId("doppel-empty")).toBeNull();
  });

  it("asks once whether it may do on its own what you kept doing, with the buttons under it", async () => {
    markDoppelIntroRead();
    chat(
      view({
        checkQuestion: checks(),
        permissionOffers: [
          { capability: "fix", times: 3 },
          { capability: "research", times: 5 },
        ],
        sources: [source({ origin: "repo", status: "needs_consent", consentHash: "h" })],
      }),
    );
    // A question like the others: after the check question, before the repository's.
    expect(rowKinds()).toEqual(["checks", "offer", "offer", "consent"]);
    const offers = screen.getAllByTestId("doppel-offer");
    expect(offers.map((o) => o.dataset.capability)).toEqual(["fix", "research"]);
    expect(offers[0]!.textContent).toContain(
      "You started the fixes I suggested 3 times here. Should I start fixes in a new worktree on my own in this project from now on?",
    );
    expect(offers[0]!.textContent).toContain("never merges");
    // Starting fixes on its own is not pushing them: each still asks.
    expect(offers[0]!.textContent).toContain("each one still asks you before raum pushes it");
    expect(offers[1]!.textContent).toContain(
      "You started the investigations I suggested 5 times here. Should I start investigations on my own in this project from now on?",
    );
    // Taking it back is said in the chat too, not done in Settings.
    expect(offers[1]!.textContent).toContain(
      "It stays inside your budget, and you can tell me any time to ask again.",
    );
    expect(offers[1]!.textContent).not.toContain("Settings");
    expect(screen.queryByTestId("doppel-empty")).toBeNull();
    for (const offer of offers) {
      // Answered with the buttons under it, not from a menu.
      expect(within(offer).queryByTestId("doppel-message-menu")).toBeNull();
      const buttons = within(within(offer).getByTestId("doppel-choices")).getAllByRole("button");
      expect(buttons.map((b) => b.textContent)).toEqual(["Yes, on your own", "Keep asking"]);
      expect(buttons[0]!.hasAttribute("data-primary")).toBe(true);
      expect(buttons[1]!.hasAttribute("data-primary")).toBe(false);
    }
    await fireEvent.click(
      within(offers[0]!).getByLabelText("Yes: start fixes in a new worktree on your own"),
    );
    await fireEvent.click(
      within(offers[1]!).getByLabelText("Keep asking before you start investigations"),
    );
    expect(called("doppel_permission_set")).toEqual([
      { projectSlug: "p", capability: "fix", answer: "auto" },
      { projectSlug: "p", capability: "research", answer: "keep_asking" },
    ]);
  });

  it("asks about health checks as the ones it proposes", () => {
    chat(view({ permissionOffers: [{ capability: "observe", times: 4 }] }));
    const offer = screen.getByTestId("doppel-offer");
    expect(offer.dataset.capability).toBe("observe");
    expect(offer.textContent).toContain(
      "You allowed the health checks I asked about 4 times here. Should I run the read-only health checks I propose on my own in this project from now on?",
    );
    expect(offer.textContent).not.toContain("it proposes");
    expect(
      within(offer).getByLabelText("Yes: run the read-only health checks I propose on your own"),
    ).toBeTruthy();
    expect(screen.getByTestId("doppel-pinned").textContent).toBe(
      "1needs youMay I run the read-only health checks I propose on my own?",
    );
  });

  it("pins the question with the other things that wait for you", async () => {
    const original = Element.prototype.scrollIntoView;
    const scrolled: Element[] = [];
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled.push(this);
    };
    try {
      const setView = live(
        view({
          items: [item({ title: "First" })],
          permissionOffers: [{ capability: "research", times: 4 }],
        }),
      );
      const bar = screen.getByTestId("doppel-pinned");
      expect(bar.textContent).toBe("2need youFirst");
      await fireEvent.click(bar);
      expect(bar.textContent).toBe("2need youMay I start investigations on my own?");
      await fireEvent.click(bar);
      expect(scrolled.at(-1)).toBe(rowOf(screen.getByTestId("doppel-offer")));
      // Answered, the backend no longer offers it.
      setView(view({ items: [item({ title: "First" })] }));
      expect(screen.queryByTestId("doppel-offer")).toBeNull();
      expect(screen.getByTestId("doppel-pinned").textContent).toBe("1needs youFirst");
    } finally {
      Element.prototype.scrollIntoView = original;
    }
  });

  it("says why an answer could not be recorded, and clears that once one is", async () => {
    let fail = true;
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_permission_set" && fail) {
        throw "project.toml does not parse, so it was left alone";
      }
      return null;
    });
    chat(view({ permissionOffers: [{ capability: "fix", times: 3 }] }));
    await fireEvent.click(screen.getByText("Yes, on your own"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "project.toml does not parse, so it was left alone",
      ),
    );
    // Still asked: nothing was recorded.
    expect(screen.getByTestId("doppel-offer")).toBeTruthy();
    fail = false;
    await fireEvent.click(screen.getByText("Keep asking"));
    await waitFor(() => expect(screen.queryByTestId("doppel-hint")).toBeNull());
    expect(called("doppel_permission_set")).toEqual([
      { projectSlug: "p", capability: "fix", answer: "auto" },
      { projectSlug: "p", capability: "fix", answer: "keep_asking" },
    ]);
  });

  it("answers another project's question for that project", async () => {
    chat(view(), {
      others: [
        {
          project: OTHER,
          view: view({ projectSlug: "q", permissionOffers: [{ capability: "fix", times: 6 }] }),
        },
      ],
    });
    const offer = screen.getByTestId("doppel-offer");
    expect(offer.textContent).toContain("6 times here");
    await fireEvent.click(within(offer).getByText("Yes, on your own"));
    expect(called("doppel_permission_set")).toEqual([
      { projectSlug: "q", capability: "fix", answer: "auto" },
    ]);
  });
});

describe("<DoppelChat> the one-time setup", () => {
  it("asks once how much to take off your hands, until the setup ran", async () => {
    chat(view({ settings: { ...view().settings, lifecycle: null } }));
    const setup = screen.getByTestId("doppel-setup");
    expect(setup.textContent).toContain("What should I take off your hands?");
    // The setup itself is in Settings: the chat only leads there.
    expect(within(setup).queryByTestId("doppel-lifecycle")).toBeNull();
    const opened = await settingsOpened(() =>
      fireEvent.click(within(setup).getByTestId("doppel-setup-open")),
    );
    expect(opened).toEqual([{ section: "doppel" }]);
    cleanup();
    chat(
      view({
        settings: {
          ...view().settings,
          lifecycle: {
            plan: "tell",
            build: "handle",
            review: "tell",
            test: "handle",
            release: "tell",
            deploy: "tell",
            operate: "tell",
            maintain: "handle",
          },
        },
      }),
    );
    expect(screen.queryByTestId("doppel-setup")).toBeNull();
  });

  it("asks nothing of an older backend that sends no levels", () => {
    chat();
    expect(screen.queryByTestId("doppel-setup")).toBeNull();
  });
});

describe("<DoppelChat> first contact and an empty chat", () => {
  it("introduces itself once, with what it costs", () => {
    const first = chat();
    const intro = screen.getByTestId("doppel-intro");
    expect(intro.textContent).toContain("Hi, I'm doppel");
    expect(intro.textContent).toContain("yours to set for each stage of your work");
    expect(within(intro).getByTestId("doppel-disclaimer").textContent).toContain(
      "uses your harness plan or API credit",
    );
    expect(screen.getByTestId("doppel-preview").textContent).toBe("Preview");
    // Said for as long as this chat is open, read once it closes.
    first.unmount();
    chat();
    expect(screen.queryByTestId("doppel-intro")).toBeNull();
  });

  it("keeps the intro until it is read, even after doppel has already run", () => {
    chat(view({ thread: [message({ seq: 1, text: "hello" })], runsToday: 4 }));
    expect(screen.getByTestId("doppel-intro")).toBeTruthy();
    // It is the newest thing said.
    expect(rowKinds()).toEqual(["message", "intro"]);
  });

  it("says what an empty chat covers, and what it could not see", () => {
    const ago = (mins: number) => Date.now() - mins * 60_000;
    chat(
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
    chat(view({ blind: { ci: "gh is not signed in" } }));
    expect(screen.getByTestId("doppel-receipt").textContent).toBe("Nothing checked yet");
    expect(screen.getByTestId("doppel-blind").textContent).toBe(
      "Could not see: CI (gh is not signed in)",
    );
    cleanup();
    chat();
    expect(screen.getByTestId("doppel-empty").textContent).toBe(
      "Nothing yet — first check after the next heartbeat",
    );
  });

  it("says it is getting to know the project while it studies it, or why it waits", () => {
    const knowing = (h: ReturnType<typeof hydration>, over: Parameters<typeof view>[0] = {}) =>
      view({ knowledge: { facts: [], probes: [], lastStudyMs: 0, hydration: h }, ...over });
    chat(knowing(hydration("running", { phase: "files" })));
    const line = screen.getByTestId("doppel-getting-to-know");
    expect(line.textContent).toBe("Getting to know this project — reading its files…");
    expect(line.getAttribute("data-state")).toBe("running");
    // What an empty chat covers is still said under it.
    expect(screen.getByTestId("doppel-receipt").textContent).toBe(
      "Nothing yet — first check after the next heartbeat",
    );
    cleanup();
    chat(knowing(hydration("waiting", { reason: "the plan is nearly used" })));
    expect(screen.getByTestId("doppel-getting-to-know").textContent).toBe(
      "Waiting to get to know this project — the plan is nearly used.",
    );
    cleanup();
    chat(
      knowing(hydration("pending"), {
        running: true,
        activity: [activity("studying", { detail: "reading 31 chats" })],
      }),
    );
    expect(screen.getByTestId("doppel-getting-to-know").textContent).toBe(
      "Getting to know this project — reading 31 chats…",
    );
    cleanup();
    chat(knowing(hydration("done", { finishedAtMs: Date.now(), sessionsRead: 3 })));
    expect(screen.queryByTestId("doppel-getting-to-know")).toBeNull();
  });

  it("says it is paused here, with the way back in Settings", async () => {
    chat();
    expect(screen.queryByTestId("doppel-paused")).toBeNull();
    cleanup();
    chat(view({ paused: true }));
    const note = screen.getByTestId("doppel-paused");
    expect(note.textContent).toBe("Paused for this project · resume in settings");
    const opened = await settingsOpened(() =>
      fireEvent.click(within(note).getByText("resume in settings")),
    );
    expect(opened).toEqual([{ section: "doppel" }]);
    // A project file can pause it too.
    cleanup();
    chat(view({ projectConfig: projectConfig({ paused: true }) }));
    expect(screen.getByTestId("doppel-paused")).toBeTruthy();
  });

  it("keeps the last briefing reachable, folded to one line", async () => {
    chat();
    expect(screen.queryByTestId("doppel-chat-briefing")).toBeNull();
    cleanup();
    setDoppelBriefing({
      sinceMs: 0,
      untilMs: 3 * 3600_000,
      looks: 9,
      costMicros: 0,
      raised: [],
      handled: [{ projectSlug: "p", id: "h1", title: "Bump tauri", kind: "risk", status: "done" }],
      merged: [],
      checked: [{ projectSlug: "p", watch: "ci" }],
      blind: [],
      duties: [],
      closed: [],
    });
    chat();
    const box = screen.getByTestId("doppel-chat-briefing");
    expect(box.textContent).toContain("While you were away (3h): handled 1");
    expect(within(box).queryByTestId("doppel-briefing")).toBeNull();
    const toggle = within(box).getByRole("button");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    await fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(within(box).getByTestId("doppel-briefing-handled").textContent).toContain("Bump tauri");
    expect(within(box).getByTestId("doppel-briefing-cost").textContent).toBe("9 looks");
  });
});

describe("<DoppelChat> header and footer", () => {
  it("wears the face in its header, asleep while paused", () => {
    chat(view({ paused: true }));
    const face = screen.getByTestId("doppel-face");
    expect(face.dataset.presence).toBe("paused");
    expect(face.querySelector('[data-testid="doppel-figure"]')!.getAttribute("data-mood")).toBe(
      "asleep",
    );
    expect(screen.getByTestId("doppel-status").textContent).toBe("paused here");
  });

  it("says under the message box what doppel used, and opens its settings from there", async () => {
    openDoppelInbox();
    chat(view({ tempo: "production", runsToday: 3, tokensToday: 42_000, costTodayUsd: 0.03 }));
    expect(screen.getByTestId("doppel-usage").textContent).toBe("$0.03 today");
    const meter = screen.getByTestId("doppel-meter");
    expect(meter.getAttribute("title")).toBe(
      "doppel and the sessions it started cost $0.03 in the last 24 hours. Click to set a budget.",
    );
    const opened = await settingsOpened(() => fireEvent.click(meter));
    expect(opened).toEqual([{ section: "doppel" }]);
    // Settings open over doppel's space; closing them comes back to it.
    expect(doppelInbox().open).toBe(true);
  });

  it("measures a dollar budget in dollars", () => {
    chat(view({ dailyBudgetCents: 500, spentTodayUsd: 1.25 }));
    expect(screen.getByTestId("doppel-usage").textContent).toBe("$1.25 of $5.00 today");
    const fill = screen.getByTestId("doppel-usage-fill");
    expect([fill.style.width, screen.getByTestId("doppel-usage-meter").dataset.level]).toEqual([
      "25%",
      "ok",
    ]);
    // Only the plan has a window and a ceiling.
    expect(screen.queryByTestId("doppel-usage-window")).toBeNull();
    expect(screen.queryByTestId("doppel-usage-ceiling")).toBeNull();
  });

  it("measures a subscription in its plan window: everyone's use, doppel's part, where it stops", () => {
    chat(
      view({
        planShare: {
          label: "5h",
          usedPercent: 62,
          doppelPercent: 3,
          doppelUsd: 1.2,
          resetsAtMs: null,
        },
      }),
    );
    expect(screen.getByTestId("doppel-usage").textContent).toBe("3% of your 5h plan");
    expect(screen.getByTestId("doppel-usage-window").style.width).toBe("62%");
    expect(screen.getByTestId("doppel-usage-fill").style.width).toBe("3%");
    expect(screen.getByTestId("doppel-usage-ceiling").style.left).toBe("85%");
  });

  it("says nothing it cannot measure as a bar", () => {
    chat(view({ tokensToday: 42_000 }));
    expect(screen.getByTestId("doppel-usage").textContent).toBe("42k tokens today");
    expect(screen.queryByTestId("doppel-usage-meter")).toBeNull();
  });

  it("measures once for every project, not for the one open", () => {
    const shared = { dailyBudgetCents: 500 } as const;
    const here = view({ ...shared, spentTodayUsd: 2.6, pace: "full" });
    const there = view({ ...shared, projectSlug: "q", spentTodayUsd: 2.6, pace: "low" });
    chat(here, { others: [{ project: OTHER, view: there }] });
    const level = () => screen.getByTestId("doppel-usage-meter").dataset.level;
    expect(level()).toBe("warn");
    cleanup();
    chat(
      { ...there, projectSlug: "p" },
      { others: [{ project: OTHER, view: { ...here, projectSlug: "q" } }] },
    );
    expect(level()).toBe("warn");
  });

  it("has one button in its header: the gear to Settings → doppel, which opens over it", async () => {
    openDoppelInbox();
    chat();
    expect(screen.queryByLabelText("doppel options")).toBeNull();
    const opened = await settingsOpened(() =>
      fireEvent.click(screen.getByLabelText("doppel settings")),
    );
    expect(opened).toEqual([{ section: "doppel" }]);
    expect(doppelInbox().open).toBe(true);
  });
});

describe("<DoppelChat> one chat for every project", () => {
  const there = (over: Partial<DoppelView> = {}) =>
    view({
      projectSlug: "q",
      unseen: 1,
      items: [item({ id: "ffffff", title: "There", watch: "ci" })],
      thread: [
        message({ seq: 1, atMs: 5, role: "event", text: "New: There", itemId: "ffffff" }),
        message({ seq: 2, atMs: 6, text: "CI went red on main" }),
      ],
      ...over,
    });
  const both = (here = view({ items: [item({ title: "Here" })] }), other = there()) =>
    chat(here, { others: [{ project: OTHER, view: other }] });
  const box = () => screen.getByLabelText("Message doppel") as HTMLTextAreaElement;

  it("speaks for every project doppel watches, naming whose each run is", () => {
    markDoppelIntroRead();
    both(
      view({ items: [item({ title: "Here" })] }),
      there({ closed: [item({ id: "cccccc", title: "Old", status: "done", updatedAtMs: 7 })] }),
    );
    expect(screen.getByTestId("doppel-status").textContent).toBe("watching 2 projects");
    expect(screen.getAllByTestId("doppel-item").map((c) => c.textContent)).toEqual([
      expect.stringContaining("Here"),
      expect.stringContaining("There"),
      expect.stringContaining("Old"),
    ]);
    // A message says once whose it is; each job names its project, its mark
    // in the project's colour in the gutter.
    expect(
      screen.getAllByTestId("doppel-project-tag").map((t) => [t.dataset.project, t.textContent]),
    ).toEqual([["q", "αOther"]]);
    expect(screen.getAllByTestId("doppel-job-project").map((t) => t.textContent)).toEqual([
      "Project",
      "Other",
      "Other",
    ]);
    const marks = screen.getAllByTestId("doppel-job-sigil");
    expect(marks.map((m) => [m.textContent, m.style.color])).toEqual([
      ["α", "rgb(136, 136, 136)"],
      ["α", "rgb(136, 136, 136)"],
      ["α", "rgb(136, 136, 136)"],
    ]);
    // The card's own line is one of its steps, not a message.
    expect(screen.getAllByTestId("doppel-message").map((m) => m.textContent)).toEqual([
      "CI went red on main",
    ]);
    expect(screen.getByTestId("doppel-pinned").textContent).toContain("2need you");
  });

  it("leaves out projects doppel is off for, and names none when it speaks for one", () => {
    markDoppelIntroRead();
    both(view({ items: [item({ title: "Here" })] }), there({ enabled: false }));
    expect(screen.getAllByTestId("doppel-item")).toHaveLength(1);
    expect(screen.queryByText("There")).toBeNull();
    expect(screen.queryByTestId("doppel-project-tag")).toBeNull();
    expect(screen.getByTestId("doppel-status").textContent).toBe("1 open");
    // Nothing to name with @ either.
    expect(box().placeholder).toBe("Message doppel…");
  });

  it("says for which project doppel is working", () => {
    both(view(), there({ running: true }));
    expect(screen.getByTestId("doppel-status").textContent).toBe("Other · checking…");
    expect(screen.getByTestId("doppel-thread-busy").textContent).toBe("checking…");
  });

  /** Send `text` and wait until doppel has taken it. */
  const sendNow = async (text: string) => {
    const before = called("doppel_send").length;
    await waitFor(() => expect(screen.queryByTestId("doppel-thread-busy")).toBeNull());
    await fireEvent.input(box(), { target: { value: text } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => expect(called("doppel_send")).toHaveLength(before + 1));
    return called("doppel_send")[before];
  };

  it("a leading mention sends it to that project", async () => {
    let answer: () => void = () => {};
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_send" ? new Promise<void>((r) => (answer = r)) : null,
    );
    both();
    await fireEvent.input(box(), { target: { value: "@q is CI red?" } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    expect(called("doppel_send")).toEqual([
      { projectSlug: "q", text: "@q is CI red?", scope: "project", replyTo: null },
    ]);
    // What was sent names the project the way the conversation does.
    const out = screen.getByTestId("doppel-outgoing");
    expect(within(out).getByTestId("doppel-mention").textContent).toBe("α Other");
    answer();
    await waitFor(() => expect(screen.queryByTestId("doppel-outgoing")).toBeNull());

    // A project's name works as well as its slug, after a space or two.
    await fireEvent.input(box(), { target: { value: "  @Other and the deploy?" } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    answer();
    await waitFor(() => expect(called("doppel_send")).toHaveLength(2));
    expect(called("doppel_send")[1]).toEqual({
      projectSlug: "q",
      text: "@Other and the deploy?",
      scope: "project",
      replyTo: null,
    });
  });

  it("a mention inside the text does not change where the message goes", async () => {
    both();
    // Typed or pasted later in the text, a name goes to the project in front.
    for (const text of ["and @Other?", "is CI red in @q.", "mail me @nobody", "@nobody look"]) {
      expect(await sendNow(text)).toEqual({
        projectSlug: "p",
        text,
        scope: "project",
        replyTo: null,
      });
    }
    // Picked from the @ list, it stands at the start and goes there.
    await waitFor(() => expect(screen.queryByTestId("doppel-thread-busy")).toBeNull());
    await fireEvent.input(box(), { target: { value: "@oth" } });
    await fireEvent.click(within(screen.getByTestId("doppel-mentions")).getByText("Other"));
    expect(box().value).toBe("@q ");
    await fireEvent.input(box(), { target: { value: "@q about CI" } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => expect(called("doppel_send")).toHaveLength(5));
    expect(called("doppel_send")[4]).toEqual({
      projectSlug: "q",
      text: "@q about CI",
      scope: "project",
      replyTo: null,
    });
    // `@all`: every project, kept in the active one's chat.
    expect(await sendNow("@all no CI please")).toEqual({
      projectSlug: "p",
      text: "@all no CI please",
      scope: "all",
      replyTo: null,
    });
  });

  it("Reply sends the message as an answer to it", async () => {
    markDoppelIntroRead();
    both(view({ thread: [message({ seq: 3, atMs: 4, text: "Two Dependabot PRs wait." })] }));
    const said = screen
      .getAllByTestId("doppel-message")
      .find((m) => m.textContent?.includes("Two Dependabot"))!;
    await choose(within(rowOf(said)).getByTestId("doppel-message-menu"), "Reply");
    expect(screen.getByTestId("doppel-replying").textContent).toContain(
      "Replying to: Two Dependabot PRs wait.",
    );
    // It goes to the project of what it answers, whatever it names.
    expect(await sendNow("unlike @q, merge them")).toEqual({
      projectSlug: "p",
      text: "unlike @q, merge them",
      scope: "project",
      replyTo: { seq: 3 },
    });
    expect(screen.queryByTestId("doppel-replying")).toBeNull();

    // A card is answered through the line that announced it; × stops it.
    await choose(screen.getByLabelText("Actions for: There"), "Reply");
    expect(screen.getByTestId("doppel-replying").textContent).toContain("Replying to: There");
    await fireEvent.click(screen.getByLabelText("Stop replying"));
    expect(screen.queryByTestId("doppel-replying")).toBeNull();
    expect(await sendNow("plain")).toEqual({
      projectSlug: "p",
      text: "plain",
      scope: "project",
      replyTo: null,
    });
    await choose(screen.getByLabelText("Actions for: There"), "Reply");
    expect(await sendNow("why is it red?")).toEqual({
      projectSlug: "q",
      text: "why is it red?",
      scope: "project",
      replyTo: { seq: 1 },
    });
  });

  it("quotes what a reply answers when that is further up", () => {
    markDoppelIntroRead();
    chat(
      view({
        thread: [
          message({ seq: 1, text: "Two Dependabot PRs wait for you." }),
          message({ seq: 2, text: "CI is green again." }),
          message({
            seq: 3,
            role: "user",
            text: "merge them",
            replyTo: 1,
            replyCertainty: "explicit",
          }),
          message({ seq: 4, text: "Merged both." }),
          message({ seq: 5, role: "user", text: "thanks", replyTo: 4, replyCertainty: "explicit" }),
          message({
            seq: 6,
            role: "user",
            text: "and CI?",
            replyTo: 2,
            replyCertainty: "probable",
          }),
        ],
      }),
    );
    expect(screen.getAllByTestId("doppel-reply-quote").map((q) => q.textContent)).toEqual([
      "↪ Two Dependabot PRs wait for you.",
    ]);
  });

  it("suggests projects while a leading @ is typed, and picks one without sending", async () => {
    both();
    expect(box().placeholder).toBe("Message doppel… @ names a project");
    await fireEvent.input(box(), { target: { value: "@" } });
    const options = () =>
      within(screen.getByTestId("doppel-mentions"))
        .getAllByRole("option")
        .map((o) => [o.textContent, o.getAttribute("aria-selected")]);
    expect(options()).toEqual([
      ["All projects@all", "true"],
      ["αProject@p", "false"],
      ["αOther@q", "false"],
    ]);
    await fireEvent.keyDown(box(), { key: "ArrowDown" });
    await fireEvent.keyDown(box(), { key: "ArrowDown" });
    expect(options()[2]).toEqual(["αOther@q", "true"]);
    await fireEvent.keyDown(box(), { key: "Enter" });
    expect(box().value).toBe("@q ");
    expect(screen.queryByTestId("doppel-mentions")).toBeNull();
    expect(called("doppel_send")).toHaveLength(0);

    // Typing narrows it; Escape puts the list away and leaves the text.
    await fireEvent.input(box(), { target: { value: "@oth" } });
    expect(options()).toEqual([["αOther@q", "true"]]);
    await fireEvent.keyDown(box(), { key: "Escape" });
    expect(screen.queryByTestId("doppel-mentions")).toBeNull();
    expect(box().value).toBe("@oth");
    // Up from the first wraps to the last; Tab picks like Enter.
    await fireEvent.input(box(), { target: { value: "@" } });
    await fireEvent.keyDown(box(), { key: "ArrowUp" });
    expect(options()[2]).toEqual(["αOther@q", "true"]);
    await fireEvent.keyDown(box(), { key: "Tab" });
    expect(box().value).toBe("@q ");
    // A click picks too, "All projects" as well.
    await fireEvent.input(box(), { target: { value: "@pro" } });
    await fireEvent.click(within(screen.getByTestId("doppel-mentions")).getByText("Project"));
    expect(box().value).toBe("@p ");
    await fireEvent.input(box(), { target: { value: "@a" } });
    await fireEvent.click(within(screen.getByTestId("doppel-mentions")).getByText("All projects"));
    expect(box().value).toBe("@all ");
    // Later in the text an @ names nothing, so nothing is offered.
    await fireEvent.input(box(), { target: { value: "ask @" } });
    expect(screen.queryByTestId("doppel-mentions")).toBeNull();
  });

  it("gives a refused message back, saying for which project it was", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_send") throw "daily_cap";
      return null;
    });
    both();
    await fireEvent.input(box(), { target: { value: "@q look again" } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Other: today's runs for this project are used up",
      ),
    );
    expect(box().value).toBe("@q look again");
  });

  it("shows the projects a message names, and leaves other @words alone", () => {
    both(
      view({
        thread: [message({ seq: 1, text: "Same failure as in @q, unlike @nobody." })],
      }),
    );
    const said = screen
      .getAllByTestId("doppel-message")
      .find((m) => m.textContent?.includes("Same failure"))!;
    expect(
      within(said)
        .getAllByTestId("doppel-mention")
        .map((m) => m.textContent),
    ).toEqual(["α Other"]);
    expect(said.textContent).toContain("Same failure as in α Other, unlike @nobody.");
  });

  it("does not make mentions of a project it does not speak for", () => {
    chat(view({ thread: [message({ seq: 1, text: "see @q" })] }));
    expect(screen.queryByTestId("doppel-mention")).toBeNull();
    expect(screen.getByTestId("doppel-message").textContent).toBe("see @q");
  });
});

describe("<DoppelChat> what was seen", () => {
  it("marks the project seen when it opens (everything rendered counts without an observer)", async () => {
    chat(view({ unseen: 1, items: [item()] }));
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "p", itemIds: ["ab12cd"] }]),
    );
  });

  it("marks nothing seen until a card was actually on screen", async () => {
    const io = fakeIntersection();
    chat(
      view({
        unseen: 2,
        items: [item({ id: "aaaaaa", title: "Top" }), item({ id: "bbbbbb", title: "Below" })],
        thread: [message({ seq: 1, text: "hello" })],
      }),
    );
    const [top, below] = screen.getAllByTestId("doppel-item").map(rowOf);
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(0);
    // A message on screen is not a card: the cards may all be below the fold.
    io.reveal(rowOf(screen.getByTestId("doppel-message")));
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
    chat(view({ unseen: 1, thread: [message({ seq: 1, text: "hello" })] }));
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(0);
    io.reveal(rowOf(screen.getByTestId("doppel-message")));
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "p", itemIds: [] }]),
    );
  });

  it("marks a project with nothing waiting seen once what it checked was shown", async () => {
    const io = fakeIntersection();
    chat(view({ unseen: 1 }));
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(0);
    io.reveal(screen.getByTestId("doppel-empty"));
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "p", itemIds: [] }]),
    );
  });

  it("marks again only for what arrives while it is open", async () => {
    const setView = live(view({ items: [item()] }));
    await waitFor(() => expect(called("doppel_mark_seen")).toHaveLength(1));
    // Something new arrives and is shown.
    setView(view({ unseen: 1, items: [item(), item({ id: "bbbbbb", title: "New one" })] }));
    await waitFor(() => expect(called("doppel_mark_seen")).toHaveLength(2));
    expect(called("doppel_mark_seen")[1]).toEqual({
      projectSlug: "p",
      itemIds: ["ab12cd", "bbbbbb"],
    });
    // Nothing new is waiting: another row is no reason to mark again.
    setView(
      view({
        unseen: 0,
        items: [item(), item({ id: "bbbbbb", title: "New one" })],
        thread: [message({ seq: 1, text: "noted" })],
      }),
    );
    await Promise.resolve();
    await Promise.resolve();
    expect(called("doppel_mark_seen")).toHaveLength(2);
  });

  it("marks every project whose content was shown", async () => {
    chat(view({ items: [item({ title: "Here" })] }), {
      others: [
        {
          project: OTHER,
          view: view({
            projectSlug: "q",
            unseen: 1,
            items: [item({ id: "ffffff", title: "There", watch: "ci" })],
          }),
        },
      ],
    });
    // Both projects' cards were rendered (no observer here).
    await waitFor(() => expect(called("doppel_mark_seen")).toHaveLength(2));
    expect(called("doppel_mark_seen")).toEqual(
      expect.arrayContaining([
        { projectSlug: "p", itemIds: ["ab12cd"] },
        { projectSlug: "q", itemIds: ["ffffff"] },
      ]),
    );
  });
});

describe("<DoppelChat> where a project stands", () => {
  const question = {
    id: "q1q1q1",
    text: "v2.1.0 was published on 28 Nov. Do people rely on it?",
    askedMs: 50,
  };

  it("situation question shows Yes and No and calls answer", async () => {
    markDoppelIntroRead();
    chat(
      view({
        thread: [message({ seq: 1, atMs: 10 }), message({ seq: 2, atMs: 90 })],
        situationQuestion: question,
      }),
    );
    // Where it was asked, between the messages around it.
    expect(rowKinds()).toEqual(["message", "situation_question", "message"]);
    const asked = screen.getByTestId("doppel-situation-question");
    expect(asked.textContent).toContain("v2.1.0 was published on 28 Nov. Do people rely on it?");
    // Answered with the buttons under it, not from a menu.
    expect(within(asked).queryByTestId("doppel-message-menu")).toBeNull();
    const buttons = within(within(asked).getByTestId("doppel-choices")).getAllByRole("button");
    expect(buttons.map((b) => b.textContent)).toEqual(["Yes", "No"]);
    await fireEvent.click(buttons[0]!);
    await fireEvent.click(buttons[1]!);
    expect(called("doppel_situation_answer")).toEqual([
      { projectSlug: "p", questionId: "q1q1q1", yes: true },
      { projectSlug: "p", questionId: "q1q1q1", yes: false },
    ]);
  });

  it("says so when an answer is not taken", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_situation_answer") throw "That question was already answered.";
      return null;
    });
    chat(view({ situationQuestion: question }));
    await fireEvent.click(screen.getByLabelText(`No: ${question.text}`));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Could not record your answer: That question was already answered.",
      ),
    );
  });

  it("a text approval is a question with Allow and Not this one", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async (cmd: unknown, args: unknown) =>
      cmd === "doppel_text_approve"
        ? (args as { allow: boolean }).allow
          ? "doppel follows DOPPEL.md as it is now, and asks again when it changes."
          : Promise.reject("It changed again; doppel will ask about the new version.")
        : null,
    );
    const approval = {
      path: "DOPPEL.md",
      blob: "ab12",
      text: "DOPPEL.md in Shop has changed since you last said doppel may follow it. Should doppel follow it as it is now? Until you say yes, nothing it says starts work on its own.",
      preview: "Watch the nightly export.",
      askedMs: 50,
    };
    chat(
      view({
        thread: [message({ seq: 1, atMs: 10 }), message({ seq: 2, atMs: 90 })],
        textApprovals: [approval],
      }),
    );
    // Asked at the end, like every question that waits on the user.
    expect(rowKinds()).toEqual(["message", "message", "text_approval"]);
    const asked = screen.getByTestId("doppel-text-approval");
    expect(asked.textContent).toContain(approval.text);
    const buttons = within(within(asked).getByTestId("doppel-choices")).getAllByRole("button");
    expect(buttons.map((b) => b.textContent)).toEqual(["Allow", "Not this one"]);
    // The file is behind the ⋯ menu.
    expect(within(asked).queryByTestId("doppel-text-preview")).toBeNull();
    await choose(screen.getByLabelText(`Actions for: ${approval.text}`), "Show the file");
    expect(within(asked).getByTestId("doppel-text-preview").textContent).toBe(
      "Watch the nightly export.",
    );
    expect(called("doppel_text_approve")).toEqual([]);
    await fireEvent.click(buttons[0]!);
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "doppel follows DOPPEL.md as it is now",
      ),
    );
    await waitFor(() => expect((buttons[1] as HTMLButtonElement).disabled).toBe(false));
    await fireEvent.click(buttons[1]!);
    expect(called("doppel_text_approve")).toEqual([
      { projectSlug: "p", path: "DOPPEL.md", blob: "ab12", allow: true },
      { projectSlug: "p", path: "DOPPEL.md", blob: "ab12", allow: false },
    ]);
    // A file that changed again is refused with the reason.
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("It changed again"),
    );
  });

  it("Why this shows item.because", async () => {
    chat(
      view({
        items: [
          item({
            id: "aaaaaa",
            title: "Review pull request #41",
            because: "pull request #41, opened on 2 Dec, waits for your review",
          }),
          item({ id: "bbbbbb", title: "Without a reason" }),
        ],
      }),
    );
    const card = (title: string) =>
      screen.getAllByTestId("doppel-item").find((el) => el.textContent?.includes(title))!;
    expect(within(card("Review pull request #41")).queryByTestId("doppel-why")).toBeNull();
    await choose(screen.getByLabelText("Actions for: Review pull request #41"), "Why this?");
    expect(within(card("Review pull request #41")).getByTestId("doppel-why").textContent).toBe(
      "Picked on its own: pull request #41, opened on 2 Dec, waits for your review.",
    );
    // A card doppel did not pick on its own has no such entry.
    await fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await fireEvent.keyDown(screen.getByLabelText("Actions for: Without a reason"), {
      key: "Enter",
    });
    const items = await screen.findAllByRole("menuitem");
    expect(items.map((el) => el.textContent)).not.toContain("Why this?");
  });
});

describe("<DoppelChat> what a message changed", () => {
  const box = () => screen.getByLabelText("Message doppel") as HTMLTextAreaElement;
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
  const said = (text: string) =>
    screen.getAllByTestId("doppel-message").find((m) => m.textContent?.includes(text))!;
  const menuOf = (el: Element) => within(rowOf(el)).queryByTestId("doppel-message-menu");

  it("the To line follows the leading mention and the reply", async () => {
    markDoppelIntroRead();
    chat(view({ thread: [message({ seq: 3, text: "Two Dependabot PRs wait." })] }), {
      others: [
        {
          project: OTHER,
          view: view({
            projectSlug: "q",
            thread: [message({ seq: 4, atMs: 5, text: "CI went red on main" })],
          }),
        },
      ],
    });
    const to = () => screen.getByTestId("doppel-to").textContent;
    expect(to()).toBe("To doppel · Project");
    await fireEvent.input(box(), { target: { value: "@q is CI red?" } });
    expect(to()).toBe("To doppel · Other");
    await fireEvent.input(box(), { target: { value: "@all no CI please" } });
    expect(to()).toBe("To doppel · all projects");
    // Later in the text a name moves nothing.
    await fireEvent.input(box(), { target: { value: "is it @q?" } });
    expect(to()).toBe("To doppel · Project");
    // A reply goes to the project of what it answers, whatever it names.
    await choose(menuOf(said("CI went red"))!, "Reply");
    expect(to()).toBe("To doppel · Other");
    await fireEvent.input(box(), { target: { value: "@p but here?" } });
    expect(to()).toBe("To doppel · Other");
    // Picking another project from the @ list drops the reply.
    await fireEvent.input(box(), { target: { value: "@pro" } });
    await fireEvent.click(within(screen.getByTestId("doppel-mentions")).getByText("Project"));
    expect(screen.queryByTestId("doppel-replying")).toBeNull();
    expect(to()).toBe("To doppel · Project");
  });

  it("Reply in a doppel message's menu shows the reply chip and sends with replyTo", async () => {
    markDoppelIntroRead();
    chat(view({ thread: [message({ seq: 3, text: "Shall I look into the flaky test?" })] }));
    await choose(menuOf(said("Shall I look"))!, "Reply");
    expect(screen.getByTestId("doppel-replying").textContent).toContain(
      "Replying to: Shall I look into the flaky test?",
    );
    await fireEvent.input(box(), { target: { value: "yes" } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => expect(called("doppel_send")).toHaveLength(1));
    expect(called("doppel_send")[0]).toEqual({
      projectSlug: "p",
      text: "yes",
      scope: "project",
      replyTo: { seq: 3 },
    });
    expect(screen.queryByTestId("doppel-replying")).toBeNull();
  });

  it("Reply on a card whose line is gone answers the card itself", async () => {
    markDoppelIntroRead();
    chat(view({ items: [item()] }));
    await choose(screen.getByLabelText("Actions for: Cover the retry path with a test"), "Reply");
    expect(screen.getByTestId("doppel-replying").textContent).toContain(
      "Replying to: Cover the retry path with a test",
    );
    await fireEvent.input(box(), { target: { value: "that's wrong, it has a test" } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => expect(called("doppel_send")).toHaveLength(1));
    expect(called("doppel_send")[0]).toEqual({
      projectSlug: "p",
      text: "that's wrong, it has a test",
      scope: "project",
      replyTo: { itemId: "ab12cd" },
    });
  });

  it("a question from an effect shows its buttons and then its outcome", async () => {
    markDoppelIntroRead();
    const asking = effect({
      id: 7,
      kind: "instruction",
      state: "awaiting",
      receiptSeq: 11,
      line: "Stop watching issues for Project?",
      undoLabel: null,
      choices: [
        { choice: "accept", label: "Stop watching" },
        { choice: "decline", label: "Keep watching" },
      ],
    });
    const thread = [
      message({ seq: 10, role: "user", text: "stop telling me about issues", ingest: "done" }),
      message({ seq: 11, text: "Stop watching issues for Project?", replyTo: 10 }),
    ];
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_effect_confirm" ? { ...asking, state: "applied", outcome: "Saved." } : null,
    );
    const setView = live(view({ thread, effects: [asking] }));
    const row = rowOf(said("Stop watching issues"));
    const buttons = within(row)
      .getAllByRole("button")
      .filter((b) => b.closest("[data-testid=doppel-choices]"));
    expect(buttons.map((b) => b.textContent)).toEqual(["Stop watching", "Keep watching"]);
    // Only the user's message under it has no buttons.
    expect(within(rowOf(said("stop telling me"))).queryByTestId("doppel-choices")).toBeNull();
    await fireEvent.click(within(row).getByText("Stop watching"));
    expect(called("doppel_effect_confirm")).toEqual([
      { projectSlug: "p", effectId: 7, choice: "accept" },
    ]);
    // Answered (the backend says so): the answer, quietly, and no buttons.
    setView(
      view({ thread, effects: [{ ...asking, state: "applied", outcome: "Saved.", choices: [] }] }),
    );
    const answered = rowOf(said("Stop watching issues"));
    expect(within(answered).queryByTestId("doppel-choices")).toBeNull();
    expect(within(answered).getByTestId("doppel-outcome").textContent).toBe("Saved.");
  });

  it("Undo in a receipt's menu calls undoDoppelEffect", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_effect_undo") throw "It changed since; nothing was undone.";
      return null;
    });
    chat(
      view({
        thread: [
          message({ seq: 10, role: "user", text: "add a card for the retry path", ingest: "done" }),
          message({ seq: 11, text: "Added a card: Cover the retry path", replyTo: 10 }),
        ],
        effects: [
          effect({ id: 3 }),
          effect({
            id: 4,
            ord: 1,
            kind: "instruction",
            undoLabel: "Undo: forget this instruction",
          }),
        ],
      }),
    );
    // The user's own message has nothing to do in it.
    expect(menuOf(said("add a card"))).toBeNull();
    const menu = menuOf(said("Added a card"))!;
    await fireEvent.keyDown(menu, { key: "Enter" });
    expect((await screen.findAllByRole("menuitem")).map((i) => i.textContent)).toEqual([
      "Reply",
      "Undo: remove the card",
      "Undo: forget this instruction",
    ]);
    await fireEvent.keyDown(screen.getByText("Undo: forget this instruction"), { key: "Enter" });
    await waitFor(() =>
      expect(called("doppel_effect_undo")).toEqual([{ projectSlug: "p", effectId: 4 }]),
    );
    // Why not, in words.
    await waitFor(() =>
      expect(screen.getByText("It changed since; nothing was undone.")).toBeTruthy(),
    );
  });

  it("Undo on a merge doppel made opens its revert, and goes once it is reverting", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async () => null);
    const thread = [
      message({
        seq: 20,
        role: "event",
        text: "Merged #52 Fix the cache key once its checks passed.",
        itemId: "ab12cd",
      }),
      message({ seq: 21, role: "event", text: "Merged #45 Bump vite once its checks passed." }),
    ];
    const setView = live(
      view({
        items: [item()],
        thread,
        merges: [
          { seq: 20, state: "undo" },
          { seq: 21, state: "undo" },
        ],
      }),
    );
    // On the fix's job, and on a line of its own.
    const job = screen.getByTestId("doppel-job");
    await fireEvent.click(within(job).getByTestId("doppel-merge-undo"));
    const line = rowOf(said("Merged #45"));
    await fireEvent.click(within(line).getByTestId("doppel-merge-undo"));
    await waitFor(() =>
      expect(called("doppel_undo_merges")).toEqual([
        { projectSlug: "p", seq: 20 },
        { projectSlug: "p", seq: 21 },
      ]),
    );
    setView(
      view({
        items: [item()],
        thread,
        merges: [
          { seq: 20, state: "reverting" },
          { seq: 21, state: "reverted" },
        ],
      }),
    );
    expect(screen.queryAllByTestId("doppel-merge-undo")).toEqual([]);
  });

  it("a failed message offers Send again", async () => {
    markDoppelIntroRead();
    chat(
      view({
        thread: [
          message({ seq: 10, role: "user", text: "look at the deploy", ingest: "failed" }),
          message({ seq: 12, role: "user", text: "and the logs", ingest: "done" }),
        ],
      }),
    );
    expect(menuOf(said("and the logs"))).toBeNull();
    await choose(menuOf(said("look at the deploy"))!, "Send again");
    await waitFor(() =>
      expect(called("doppel_message_retry")).toEqual([{ projectSlug: "p", seq: 10 }]),
    );
  });

  it("scrolling to the top loads older messages and keeps the position", async () => {
    markDoppelIntroRead();
    const pages: Record<number, unknown> = {
      50: {
        messages: [
          message({ seq: 48, role: "user", text: "older question", atMs: 48 }),
          message({ seq: 49, text: "older answer", atMs: 49, replyTo: 48 }),
        ],
        effects: [],
        atStart: false,
      },
      48: {
        messages: [message({ seq: 1, role: "user", text: "the very first", atMs: 1 })],
        effects: [],
        atStart: true,
      },
    };
    invoke.mockImplementation(async (cmd: unknown, args: unknown) =>
      cmd === "doppel_thread_page" ? pages[(args as { beforeSeq: number }).beforeSeq] : null,
    );
    chat(view({ thread: [message({ seq: 50, text: "newest", atMs: 50 })] }));
    const thread = screen.getByTestId("doppel-thread");
    // A box 100 px per row.
    Object.defineProperty(thread, "scrollHeight", {
      configurable: true,
      get: () => document.querySelectorAll("li[data-kind]").length * 100,
    });
    thread.scrollTop = 10;
    await fireEvent.scroll(thread);
    await waitFor(() => expect(screen.getByText("older answer")).toBeTruthy());
    expect(called("doppel_thread_page")).toEqual([{ projectSlug: "p", beforeSeq: 50, limit: 40 }]);
    // Where the reader was: two rows further down, the same message in view.
    expect(thread.scrollTop).toBe(210);
    expect(screen.queryByTestId("doppel-start")).toBeNull();
    // Again, to the first message.
    thread.scrollTop = 0;
    await fireEvent.scroll(thread);
    await waitFor(() => expect(screen.getByText("the very first")).toBeTruthy());
    expect(called("doppel_thread_page")).toHaveLength(2);
    expect(screen.getByTestId("doppel-start").textContent).toBe(
      "Start of your conversation with doppel",
    );
    // At the top of the conversation.
    expect(
      screen.getByLabelText("Conversation").firstElementChild?.getAttribute("data-testid"),
    ).toBe("doppel-start");
    // Nothing older to ask for.
    await fireEvent.scroll(thread);
    expect(called("doppel_thread_page")).toHaveLength(2);
    // The older rows are in order.
    const texts = screen.getAllByTestId("doppel-message").map((m) => m.textContent);
    expect(texts).toEqual(["the very first", "older question", "older answer", "newest"]);
  });
});

describe("<DoppelChat> what doppel owes", () => {
  /** Where doppel said it: a duty it follows is a job, the rest a message. */
  const said = (text: string) =>
    [...screen.queryAllByTestId("doppel-job"), ...screen.queryAllByTestId("doppel-message")].find(
      (m) => m.textContent?.includes(text),
    )!;
  const menuOf = (el: Element) => within(rowOf(el)).queryByTestId("doppel-message-menu");
  const duty = (over: Partial<DoppelDuty> = {}): DoppelDuty => ({
    id: "d1",
    kind: "verify",
    state: "blocked",
    nextActor: "developer",
    title: "cargo test on main",
    result: "No CI workflow runs cargo test.",
    dueMs: null,
    retryAtMs: null,
    itemId: null,
    createdAtMs: Date.now() - 3 * 3600_000,
    updatedAtMs: Date.now() - 3600_000,
    closedAtMs: null,
    link: null,
    checkedAtMs: Date.now() - 4 * 60_000,
    actions: ["done", "drop"],
    standing: false,
    coveredBy: null,
    ...over,
  });
  const owing = (d: DoppelDuty) =>
    view({
      thread: [message({ seq: 5, text: "cargo test was not run on main.", dutyId: d.id })],
      duties: [d],
    });

  it("a message whose duty waits on you is pinned, and its menu settles it", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_duty_settle") throw "That is settled already.";
      return null;
    });
    chat(owing(duty()));
    expect(screen.getByTestId("doppel-pinned").textContent).toBe("1needs youcargo test on main");
    const menu = menuOf(said("cargo test was not run"))!;
    await fireEvent.keyDown(menu, { key: "Enter" });
    expect((await screen.findAllByRole("menuitem")).map((i) => i.textContent)).toEqual([
      "Reply",
      "Already done",
      "Not needed",
    ]);
    await fireEvent.keyDown(screen.getByText("Not needed"), { key: "Enter" });
    await waitFor(() =>
      expect(called("doppel_duty_settle")).toEqual([
        { projectSlug: "p", dutyId: "d1", how: "drop" },
      ]),
    );
    await waitFor(() =>
      expect(screen.getByText("Could not save that: That is settled already.")).toBeTruthy(),
    );
  });

  it("asks whether to fix a project's updates, and which packages", async () => {
    markDoppelIntroRead();
    const updates = (leftOut: string[] = []) =>
      owing(
        duty({
          kind: "maintain",
          state: "waiting",
          title: "Dependency updates",
          result: null,
          actions: ["fix", "investigate", "choose", "hold"],
          fixes: [
            { package: "tar", to: "7.5.4", severity: "high", leftOut: leftOut.includes("tar") },
            { package: "ws", to: "8.17.1", severity: "critical", leftOut: leftOut.includes("ws") },
          ],
        }),
      );
    chat(updates());
    const row = () => rowOf(said("cargo test was not run"));
    expect(within(row()).getByTestId("doppel-fix-choices").textContent).toBe(
      "tar to 7.5.4 · highws to 8.17.1 · critical",
    );
    // What a yes does, in one breath.
    expect(within(row()).getByTestId("doppel-fix-question").textContent).toBe(
      "Should I update tar and ws? Claude works on it in a new worktree and commits there. I ask again before anything is pushed.",
    );
    expect(
      within(within(row()).getByTestId("doppel-choices"))
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Fix it", "Not now"]);
    // The menu leaves a package out.
    await fireEvent.keyDown(menuOf(said("cargo test was not run"))!, { key: "Enter" });
    const entries = (await screen.findAllByRole("menuitem")).map((i) => i.textContent);
    expect(entries).toContain("Leave out: tar");
    expect(entries).toContain("Leave out: ws");
    await fireEvent.keyDown(screen.getByText("Leave out: tar"), { key: "Enter" });
    await waitFor(() =>
      expect(called("doppel_duty_act")).toEqual([
        { projectSlug: "p", dutyId: "d1", action: "choose", arg: "tar" },
      ]),
    );
    fireEvent.click(within(row()).getByText("Fix it"));
    await waitFor(() =>
      expect(called("doppel_duty_act")[1]).toEqual({
        projectSlug: "p",
        dutyId: "d1",
        action: "fix",
        arg: null,
      }),
    );
    fireEvent.click(within(row()).getByText("Not now"));
    await waitFor(() => expect(called("doppel_duty_act")[2]).toMatchObject({ action: "hold" }));
    // Left out: struck through, not named in the question, and offered back.
    cleanup();
    chat(updates(["tar"]));
    expect(within(row()).getByTestId("doppel-fix-question").textContent).toContain(
      "Should I update ws?",
    );
    expect(
      within(row()).getByTestId("doppel-fix-choices").querySelectorAll("[data-left-out]"),
    ).toHaveLength(1);
    await fireEvent.keyDown(menuOf(said("cargo test was not run"))!, { key: "Enter" });
    expect((await screen.findAllByRole("menuitem")).map((i) => i.textContent)).toContain(
      "Include: tar",
    );
  });

  it("a duty doppel follows itself is not pinned, and a publish duty has no actions", async () => {
    markDoppelIntroRead();
    chat(owing(duty({ nextActor: "doppel" })));
    expect(screen.queryByTestId("doppel-pinned")).toBeNull();
    cleanup();
    chat(owing(duty({ kind: "publish", actions: [] })));
    const menu = menuOf(said("cargo test was not run"))!;
    await fireEvent.keyDown(menu, { key: "Enter" });
    expect((await screen.findAllByRole("menuitem")).map((i) => i.textContent)).toEqual(["Reply"]);
  });

  it("the push question asks with Allow / Not this one and sends only the duty", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_publish_answer" ? "Pushed 0123456; pull request #7." : null,
    );
    chat(owing(duty({ kind: "publish", state: "waiting", actions: [] })));
    expect(screen.getByTestId("doppel-pinned").textContent).toContain("needs you");
    await fireEvent.click(screen.getByRole("button", { name: "Allow: pushing this commit" }));
    await waitFor(() =>
      expect(called("doppel_publish_answer")).toEqual([
        { projectSlug: "p", dutyId: "d1", allow: true },
      ]),
    );
    await waitFor(() => expect(screen.getByText("Pushed 0123456; pull request #7.")).toBeTruthy());
    cleanup();
    // Settled: no buttons.
    chat(owing(duty({ kind: "publish", state: "done", actions: [] })));
    expect(screen.queryByRole("button", { name: "Allow: pushing this commit" })).toBeNull();
  });

  it("with a failure still reported and nothing pinned, it is not all clear", () => {
    markDoppelIntroRead();
    chat(
      view({
        checkedAtMs: { ci: Date.now() - 60_000 },
        duties: [
          duty({
            id: "c1",
            kind: "condition",
            state: "open",
            nextActor: "doppel",
            title: "CI build is failing on main",
            result: null,
            actions: [],
            standing: true,
          }),
        ],
      }),
    );
    expect(screen.queryByTestId("doppel-pinned")).toBeNull();
    expect(screen.getByTestId("doppel-receipt").textContent).toBe(
      "Not all clear · CI build is failing on main since 3h, checked 4m ago",
    );
  });
  // ── plan 60: the work kinds' own entries ─────────────────────────────
  const errors = (d: DoppelDuty) =>
    view({
      thread: [
        message({ seq: 7, text: "prod web logged 47 errors in the last hour.", dutyId: d.id }),
      ],
      duties: [d],
    });
  const operate = duty({
    kind: "operate",
    state: "open",
    nextActor: "doppel",
    title: "prod web: TypeError at src/api/user.ts:88",
    actions: ["investigate", "samples", "fix"],
    standing: true,
    target: "t1",
    sig: "TypeError@src/api/user.ts:88",
  });

  it("examples_open_in_a_popover_not_the_thread", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_log_samples") {
        return ["TypeError: Cannot read properties of undefined (reading 'plan') at user.ts:88"];
      }
      return null;
    });
    chat(errors(operate));
    const rows = screen.queryAllByTestId("doppel-message").length;
    await fireEvent.keyDown(menuOf(said("logged 47 errors"))!, { key: "Enter" });
    expect((await screen.findAllByRole("menuitem")).map((i) => i.textContent)).toEqual([
      "Reply",
      "Investigate",
      "Show examples",
      "Fix in a worktree",
    ]);
    await fireEvent.keyDown(screen.getByText("Show examples"), { key: "Enter" });
    const popover = await screen.findByTestId("doppel-samples");
    await waitFor(() => expect(popover.textContent).toContain("reading 'plan'"));
    expect(called("doppel_log_samples")).toEqual([
      { projectSlug: "p", target: "t1", sig: "TypeError@src/api/user.ts:88" },
    ]);
    // Never in the conversation, never sent, nothing started.
    const shown = screen.queryAllByTestId("doppel-message");
    expect(shown.length).toBe(rows);
    expect(shown.some((m) => m.textContent?.includes("reading 'plan'"))).toBe(false);
    expect(called("doppel_send")).toEqual([]);
    expect(called("doppel_duty_act")).toEqual([]);
  });

  it("a work duty's entries reach doppel_duty_act with their id", async () => {
    markDoppelIntroRead();
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_duty_act") return "Started a cleanup in a worktree.";
      return null;
    });
    const tidy = duty({
      kind: "tidy",
      state: "waiting",
      nextActor: "developer",
      title: "Tidy pass",
      actions: ["cleanup", "delete_branches", "show_findings", "drop"],
      cleanups: ["Remove unused serde_yaml", "Delete 3 dead parse helpers"],
    });
    chat(errors(tidy));
    await fireEvent.keyDown(menuOf(said("logged 47 errors"))!, { key: "Enter" });
    await fireEvent.keyDown(
      await screen.findByText("Open a cleanup PR: Delete 3 dead parse helpers"),
      { key: "Enter" },
    );
    await waitFor(() =>
      expect(called("doppel_duty_act")).toEqual([
        { projectSlug: "p", dutyId: "d1", action: "cleanup", arg: "1" },
      ]),
    );
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain(
        "Started a cleanup in a worktree.",
      ),
    );
    cleanup();
    invoke.mockClear();
    chat(errors(operate));
    await fireEvent.keyDown(menuOf(said("logged 47 errors"))!, { key: "Enter" });
    await fireEvent.keyDown(await screen.findByText("Investigate"), { key: "Enter" });
    await waitFor(() =>
      expect(called("doppel_duty_act")).toEqual([
        { projectSlug: "p", dutyId: "d1", action: "investigate", arg: null },
      ]),
    );
  });
});

describe("doppel's panel in the sidebar", () => {
  afterEach(() => setDoppelRailHost(null));

  it("asks for the sidebar while shown and draws its panel there, not a header", async () => {
    openDoppelInbox();
    expect(doppelRailWanted()).toBe(false);
    const { unmount } = chat(view({ items: [item({ id: "aaaaaa", title: "First" })] }), {
      others: [{ view: view({ projectSlug: "q" }), project: OTHER }],
    });
    expect(doppelRailWanted()).toBe(true);
    // No sidebar to draw into: the header and the pinned line say it short.
    expect(screen.getByTestId("doppel-pinned")).toBeInTheDocument();
    expect(screen.queryByTestId("doppel-rail")).toBeNull();

    const host = document.createElement("div");
    document.body.append(host);
    setDoppelRailHost(host);
    const rail = await screen.findByTestId("doppel-rail");
    expect(host.contains(rail)).toBe(true);
    expect(screen.getByTestId("doppel-panel").contains(rail)).toBe(false);
    expect(screen.queryByTestId("doppel-pinned")).toBeNull();
    expect(
      within(rail)
        .getAllByTestId("doppel-needs-item")
        .map((b) => b.textContent),
    ).toEqual(["αFirst"]);
    // A project there shows it alone, and what is written next goes there.
    const other = within(rail)
      .getAllByTestId("doppel-project")
      .find((b) => b.dataset.project === "q")!;
    await fireEvent.click(other);
    expect(screen.getByTestId("doppel-narrowed").textContent).toContain("Only Other");
    expect(within(rail).queryAllByTestId("doppel-needs-item")).toHaveLength(0);
    expect(screen.getByTestId("doppel-to").textContent).toBe("To doppel · Other");

    unmount();
    expect(doppelRailWanted()).toBe(false);
    expect(host.childElementCount).toBe(0);
    host.remove();
  });

  it("lists what doppel is working on beside what needs you, each in its project's colour", async () => {
    openDoppelInbox();
    const host = document.createElement("div");
    document.body.append(host);
    setDoppelRailHost(host);
    chat(
      view({
        researching: ["bbbbbb"],
        items: [
          item({ id: "aaaaaa", title: "Waits" }),
          item({ id: "bbbbbb", title: "Investigated" }),
          item({ id: "cccccc", title: "Fixing", status: "claimed", claimedHarness: "codex" }),
        ],
      }),
    );
    const rail = await screen.findByTestId("doppel-rail");
    const working = within(rail).getAllByTestId("doppel-working-item");
    expect(working.map((b) => b.textContent)).toEqual(["αFixing", "αInvestigated"]);
    expect((working[0]!.firstElementChild as HTMLElement).style.color).toBe("rgb(136, 136, 136)");
    expect(
      within(rail)
        .getAllByTestId("doppel-needs-item")
        .map((b) => b.textContent),
    ).toEqual(["αWaits"]);
    host.remove();
  });

  it("has no working list while doppel is quiet", async () => {
    openDoppelInbox();
    const host = document.createElement("div");
    document.body.append(host);
    setDoppelRailHost(host);
    chat(view({ items: [item({ id: "aaaaaa", title: "Waits" })] }));
    const rail = await screen.findByTestId("doppel-rail");
    expect(within(rail).queryByTestId("doppel-working-on")).toBeNull();
    host.remove();
  });
});

describe("<DoppelChat> one project alone", () => {
  const here = () =>
    view({
      items: [item({ id: "aaaaaa", title: "Here" })],
      thread: [message({ seq: 1, atMs: 4, text: "Two Dependabot PRs wait." })],
    });
  const there = (over: Partial<DoppelView> = {}) =>
    view({
      projectSlug: "q",
      items: [item({ id: "ffffff", title: "There", watch: "ci" })],
      thread: [message({ seq: 2, atMs: 6, text: "CI went red on main" })],
      ...over,
    });
  const both = (p = here(), q = there()) => chat(p, { others: [{ project: OTHER, view: q }] });
  const titles = () => screen.queryAllByTestId("doppel-item").map((c) => c.textContent);
  const said = () => screen.queryAllByTestId("doppel-message").map((m) => m.textContent);
  const box = () => screen.getByLabelText("Message doppel") as HTMLTextAreaElement;
  /** Send `text` and wait until doppel has taken it. */
  const sendNow = async (text: string) => {
    const before = called("doppel_send").length;
    await waitFor(() => expect(screen.queryByTestId("doppel-thread-busy")).toBeNull());
    await fireEvent.input(box(), { target: { value: text } });
    await fireEvent.keyDown(box(), { key: "Enter" });
    await waitFor(() => expect(called("doppel_send")).toHaveLength(before + 1));
    return called("doppel_send")[before];
  };
  let host: HTMLDivElement | undefined;
  /** The sidebar, open: doppel's panel is drawn there. */
  const sidebar = () => {
    host = document.createElement("div");
    document.body.append(host);
    setDoppelRailHost(host);
  };
  afterEach(() => {
    setDoppelRailHost(null);
    host?.remove();
    host = undefined;
  });

  it("shows one project from the panel: its messages, its cards, what waits there", async () => {
    markDoppelIntroRead();
    openDoppelInbox();
    sidebar();
    both();
    const rail = await screen.findByTestId("doppel-rail");
    const project = (slug: string) =>
      within(rail)
        .getAllByTestId("doppel-project")
        .find((b) => b.dataset.project === slug)!;
    const all = within(rail).getByTestId("doppel-project-all");
    expect(all.getAttribute("aria-pressed")).toBe("true");
    expect(titles()).toHaveLength(2);

    await fireEvent.click(project("q"));
    expect(doppelChatProject()).toBe("q");
    expect(project("q").getAttribute("aria-pressed")).toBe("true");
    expect(all.getAttribute("aria-pressed")).toBe("false");
    expect(titles()).toEqual([expect.stringContaining("There")]);
    expect(said()).toEqual(["CI went red on main"]);
    // One project's messages: none needs to say whose it is.
    expect(screen.queryByTestId("doppel-project-tag")).toBeNull();
    expect(
      within(rail)
        .getAllByTestId("doppel-needs-item")
        .map((b) => b.textContent),
    ).toEqual(["αThere"]);
    expect(screen.getByTestId("doppel-narrowed").textContent).toContain("Only Other");
    // What is written goes to it, without naming it.
    expect(screen.getByTestId("doppel-to").textContent).toBe("To doppel · Other");
    expect(await sendNow("is it flaky?")).toEqual({
      projectSlug: "q",
      text: "is it flaky?",
      scope: "project",
      replyTo: null,
    });

    // The same project again shows every project; so does the line's link.
    await fireEvent.click(project("q"));
    expect(doppelChatProject()).toBeNull();
    expect(titles()).toHaveLength(2);
    expect(screen.queryByTestId("doppel-narrowed")).toBeNull();
    await fireEvent.click(project("p"));
    expect(titles()).toEqual([expect.stringContaining("Here")]);
    expect(said()).toEqual(["Two Dependabot PRs wait."]);
    await fireEvent.click(screen.getByTestId("doppel-show-all"));
    expect(titles()).toHaveLength(2);
    expect(screen.getByTestId("doppel-to").textContent).toBe("To doppel · Project");
  });

  it("picks the project from the header's menu where the sidebar has no room", async () => {
    /** Pick `name` from the header's menu: the projects' names are in the
     *  conversation too. */
    const pick = async (name: string) => {
      await fireEvent.keyDown(screen.getByTestId("doppel-shown"), { key: "Enter" });
      await fireEvent.keyDown(await screen.findByRole("menuitem", { name }), { key: "Enter" });
    };
    markDoppelIntroRead();
    both();
    expect(screen.getByTestId("doppel-shown").textContent).toContain("All projects");
    await pick("Other");
    expect(doppelChatProject()).toBe("q");
    expect(titles()).toEqual([expect.stringContaining("There")]);
    expect(screen.getByTestId("doppel-shown").textContent).toContain("Other");
    expect(screen.getByTestId("doppel-pinned").textContent).toContain("1needs you");
    // The header's menu says which: no second line for it.
    expect(screen.queryByTestId("doppel-narrowed")).toBeNull();
    await pick("All projects");
    expect(doppelChatProject()).toBeNull();
    expect(titles()).toHaveLength(2);
  });

  it("offers no choice where it speaks for one project, and forgets one it stopped watching", () => {
    markDoppelIntroRead();
    chat(here());
    expect(screen.queryByTestId("doppel-shown")).toBeNull();
    cleanup();
    showDoppelProject("q");
    both(here(), there({ enabled: false }));
    expect(titles()).toEqual([expect.stringContaining("Here")]);
    expect(screen.queryByTestId("doppel-shown")).toBeNull();
    cleanup();
    showDoppelProject("gone");
    both();
    expect(titles()).toHaveLength(2);
    expect(screen.getByTestId("doppel-shown").textContent).toContain("All projects");
  });

  it("shows the project a message names with @ instead, and keeps @all where it is", async () => {
    both();
    showDoppelProject("q");
    expect(await sendNow("@p and here?")).toMatchObject({ projectSlug: "p", scope: "project" });
    expect(doppelChatProject()).toBe("p");
    expect(await sendNow("@all no lint warnings")).toMatchObject({
      projectSlug: "p",
      scope: "all",
    });
    expect(doppelChatProject()).toBe("p");
  });

  it("keeps the briefing, which speaks for every project, for when every project is shown", async () => {
    setDoppelBriefing({
      sinceMs: 0,
      untilMs: 3 * 3600_000,
      looks: 9,
      costMicros: 0,
      raised: [],
      handled: [{ projectSlug: "p", id: "h1", title: "Bump tauri", kind: "risk", status: "done" }],
      merged: [],
      checked: [{ projectSlug: "p", watch: "ci" }],
      blind: [],
      duties: [],
      closed: [],
    });
    showDoppelProject("q");
    both();
    expect(screen.queryByTestId("doppel-chat-briefing")).toBeNull();
    showDoppelProject(null);
    expect(await screen.findByTestId("doppel-chat-briefing")).toBeInTheDocument();
  });

  it("marks nothing seen of a project that is not shown", async () => {
    const io = fakeIntersection();
    showDoppelProject("q");
    both(view({ unseen: 1, items: [item({ id: "aaaaaa", title: "Here" })] }), there({ unseen: 1 }));
    expect(titles()).toEqual([expect.stringContaining("There")]);
    io.reveal(rowOf(screen.getByTestId("doppel-item")));
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "q", itemIds: ["ffffff"] }]),
    );
  });

  it("is never narrowed to another project than a toast or banner opens it for", () => {
    showDoppelProject("q");
    openDoppelInbox();
    expect(doppelChatProject()).toBe("q");
    openDoppelInbox({ about: { project: "q" } });
    expect(doppelChatProject()).toBe("q");
    openDoppelInbox({ about: { project: "p" } });
    expect(doppelChatProject()).toBeNull();
    showDoppelProject("q");
    openDoppelInbox({ about: "all" });
    expect(doppelChatProject()).toBeNull();
  });
});
