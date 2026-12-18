/**
 * doppel's always-on parts: they live at the app root, so the shortcut and
 * the toasts work whatever the sidebar is doing; the arrival toast carries
 * the card and only interrupts for what is worth it, a return after a long
 * absence gets one briefing, and a project's first look arrives with the
 * face reacting.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { onMount } from "solid-js";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
/** The last handler registered per event, so a test can emit one. */
const listeners = new Map<string, (ev: { payload: unknown }) => void>();
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: (ev: { payload: unknown }) => void) => {
    listeners.set(name, cb);
    return () => {
      if (listeners.get(name) === cb) listeners.delete(name);
    };
  },
}));
const toast = vi.fn();
const dismiss = vi.fn();
vi.mock("solid-sonner", () => ({
  toast: Object.assign((...a: unknown[]) => toast(...a), {
    dismiss: (...a: unknown[]) => dismiss(...a),
  }),
}));

import { DoppelBriefingToast, DoppelFixToast, DoppelRoot, DoppelToast } from "./doppel-root";
import {
  DOPPEL_AWAY_MS,
  type DoppelBriefing,
  __resetDoppelForTests,
  __setDoppelViewForTests,
  doppelBriefing,
  doppelInbox,
  doppelReaction,
  markDoppelFirstLookStarted,
  openDoppelInbox,
} from "../lib/doppel";
import { doppelItem as item, doppelViewFixture as view } from "../lib/doppel.testkit";
import { KeymapProvider, useKeymap } from "../lib/keymapContext";
import { sidebarHidden, toggleSidebarHidden } from "../lib/sidebarVisibility";
import { type ProjectListItem, setActiveProjectSlug, setProjects } from "../stores/projectStore";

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
const OTHER: ProjectListItem = { ...PROJECT, slug: "q", name: "Other", sigil: "β" };

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
/** The component the last toast was asked to render. */
const lastToast = () => toast.mock.calls.at(-1)?.[0] as (() => unknown) | undefined;

beforeEach(() => {
  setProjects([PROJECT, OTHER]);
  setActiveProjectSlug("p");
  // The fixtures have never been looked at; only the first-look tests want
  // that to start one.
  markDoppelFirstLookStarted("p");
  markDoppelFirstLookStarted("q");
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  toast.mockClear();
  dismiss.mockClear();
  if (sidebarHidden()) toggleSidebarHidden();
});

describe("<DoppelRoot> arrival toast", () => {
  it("toasts a new risk once, never what was there when it loaded", async () => {
    __setDoppelViewForTests(view({ items: [item({ id: "old111", kind: "risk" })] }));
    render(() => <DoppelRoot />);
    expect(toast).not.toHaveBeenCalled();
    __setDoppelViewForTests(
      view({
        unseen: 1,
        items: [item({ id: "old111", kind: "risk" }), item({ id: "new111", kind: "risk" })],
      }),
    );
    await waitFor(() => expect(toast).toHaveBeenCalledTimes(1));
    expect(toast.mock.calls[0]![1]).toMatchObject({ id: "doppel-new" });
    // The same view again says nothing.
    __setDoppelViewForTests(
      view({
        unseen: 1,
        running: true,
        items: [item({ id: "old111", kind: "risk" }), item({ id: "new111", kind: "risk" })],
      }),
    );
    await Promise.resolve();
    expect(toast).toHaveBeenCalledTimes(1);
  });

  it("does not interrupt for ideas, plans and loose ends", async () => {
    __setDoppelViewForTests(view());
    render(() => <DoppelRoot />);
    __setDoppelViewForTests(
      view({
        unseen: 3,
        items: [
          item({ id: "aaaaaa", watch: "ideas", kind: "next" }),
          item({ id: "bbbbbb", watch: "dependencies", kind: "next" }),
          item({ id: "cccccc" }),
        ],
      }),
    );
    await Promise.resolve();
    expect(toast).not.toHaveBeenCalled();
  });

  it("toasts doppel answering you, not its own notes", async () => {
    __setDoppelViewForTests(view({ thread: [{ seq: 1, atMs: 1, role: "user", text: "why?" }] }));
    render(() => <DoppelRoot />);
    __setDoppelViewForTests(
      view({
        thread: [
          { seq: 1, atMs: 1, role: "user", text: "why?" },
          { seq: 2, atMs: 2, role: "doppel", text: "Because the deploy failed." },
        ],
      }),
    );
    await waitFor(() => expect(toast).toHaveBeenCalledTimes(1));
    __setDoppelViewForTests(
      view({
        thread: [
          { seq: 1, atMs: 1, role: "user", text: "why?" },
          { seq: 2, atMs: 2, role: "doppel", text: "Because the deploy failed." },
          { seq: 3, atMs: 3, role: "doppel", text: "I studied the project." },
        ],
      }),
    );
    await Promise.resolve();
    expect(toast).toHaveBeenCalledTimes(1);
  });

  it("stays quiet while the chat is open", async () => {
    __setDoppelViewForTests(view());
    render(() => <DoppelRoot />);
    openDoppelInbox();
    __setDoppelViewForTests(view({ items: [item({ kind: "risk" })] }));
    await Promise.resolve();
    expect(toast).not.toHaveBeenCalled();
  });

  it("carries the card: project, title, the recommended action with its cost, and Open", async () => {
    __setDoppelViewForTests(view());
    render(() => <DoppelRoot />);
    const risk = item({ kind: "risk", watch: "ci", title: "CI is red on main" });
    __setDoppelViewForTests(view({ items: [risk] }));
    await waitFor(() => expect(toast).toHaveBeenCalledTimes(1));
    cleanup();
    render(() => <>{lastToast()?.()}</>);
    expect(screen.getByTestId("doppel-toast").textContent).toContain("Project");
    expect(screen.getByTestId("doppel-toast-label").textContent).toBe("doppel · ship · risk");
    expect(screen.getByTestId("doppel-toast-text").textContent).toBe("CI is red on main");
    expect(screen.getByTestId("doppel-toast-primary").textContent).toBe("Investigate · read-only");
    await fireEvent.click(screen.getByTestId("doppel-toast-primary"));
    await waitFor(() =>
      expect(called("doppel_research")).toEqual([{ projectSlug: "p", id: "ab12cd" }]),
    );
    await waitFor(() => expect(dismiss).toHaveBeenCalledWith("doppel-new"));
  });
});

describe("<DoppelToast>", () => {
  it("opens the chat for a card from another project, leaving the sidebar alone", async () => {
    if (!sidebarHidden()) toggleSidebarHidden();
    const there = item({ id: "ffffff", kind: "risk", watch: "deployments" });
    __setDoppelViewForTests(view({ projectSlug: "q", items: [there] }));
    render(() => (
      <DoppelToast pick={{ kind: "item", slug: "q", item: there, more: 1 }} toastId="t" />
    ));
    expect(screen.getByTestId("doppel-toast").textContent).toContain("Other");
    expect(screen.getByTestId("doppel-toast-label").textContent).toBe(
      "doppel · operate · risk · +1 more",
    );
    await fireEvent.click(screen.getByTestId("doppel-toast-open"));
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false });
    // The chat hangs from the face in the top row: the sidebar stays as it was.
    expect(sidebarHidden()).toBe(true);
    expect(dismiss).toHaveBeenCalledWith("t");
  });

  it("recommends nothing once the card was taken up meanwhile", () => {
    const taken = item({ kind: "risk", status: "claimed" });
    __setDoppelViewForTests(view({ items: [taken] }));
    render(() => (
      <DoppelToast
        pick={{ kind: "item", slug: "p", item: { ...taken, status: "open" }, more: 0 }}
        toastId="t"
      />
    ));
    expect(screen.queryByTestId("doppel-toast-primary")).toBeNull();
    expect(screen.getByTestId("doppel-toast-open")).toBeTruthy();
  });

  it("shows the gist of an answer and what it is about", async () => {
    __setDoppelViewForTests(view({ items: [item()] }));
    render(() => (
      <DoppelToast
        pick={{
          kind: "message",
          slug: "p",
          message: { seq: 2, atMs: 2, role: "doppel", text: "Investigation finished.\nLong…" },
          about: "Cover the retry path with a test",
        }}
        toastId="t"
      />
    ));
    expect(screen.getByTestId("doppel-toast-label").textContent).toBe(
      "doppel · re: Cover the retry path with a test",
    );
    expect(screen.getByTestId("doppel-toast-text").textContent).toBe("Investigation finished.");
    await fireEvent.click(screen.getByTestId("doppel-toast-open"));
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false });
  });
});

describe("<DoppelRoot> shortcut", () => {
  const Press: (p: { action: string }) => null = (p) => {
    const keymap = useKeymap();
    onMount(() => keymap.dispatch(p.action));
    return null;
  };

  it("opens the chat with the cursor in the message box, even with the sidebar hidden", () => {
    if (!sidebarHidden()) toggleSidebarHidden();
    __setDoppelViewForTests(view());
    render(() => (
      <KeymapProvider initial={[]} initialDefaults={[]}>
        <DoppelRoot />
        <Press action="open-doppel" />
      </KeymapProvider>
    ));
    expect(doppelInbox()).toEqual({ open: true, focusComposer: true });
    expect(sidebarHidden()).toBe(true);
  });

  it("does nothing before the active project's doppel has loaded", () => {
    render(() => (
      <KeymapProvider initial={[]} initialDefaults={[]}>
        <DoppelRoot />
        <Press action="open-doppel" />
      </KeymapProvider>
    ));
    expect(doppelInbox().open).toBe(false);
  });
});

describe("<DoppelRoot> the face reacts", () => {
  it("perks up when something urgent arrives, and cheers when a card was handled", async () => {
    const working = item({ id: "fix111", status: "claimed" });
    __setDoppelViewForTests(view({ items: [working] }));
    render(() => <DoppelRoot />);
    expect(doppelReaction()).toBeNull();
    __setDoppelViewForTests(view({ items: [working, item({ id: "risk11", kind: "risk" })] }));
    await waitFor(() => expect(doppelReaction()?.kind).toBe("perk"));
    __setDoppelViewForTests(
      view({
        items: [item({ id: "risk11", kind: "risk" })],
        closed: [{ ...working, status: "done" }],
      }),
    );
    await waitFor(() => expect(doppelReaction()?.kind).toBe("cheer"));
  });
});

const NOW_MS = Date.now();
const briefing = (over: Partial<DoppelBriefing> = {}): DoppelBriefing => ({
  sinceMs: NOW_MS - 2 * DOPPEL_AWAY_MS,
  untilMs: NOW_MS,
  looks: 12,
  costMicros: 40_000,
  raised: [],
  handled: [],
  merged: [],
  checked: ["pull_requests", "ci", "issues"].map((watch) => ({ projectSlug: "p", watch })),
  blind: [],
  duties: [],
  closed: [],
  ...over,
});

/** The backend side of presence: when the user left, and what happened since. */
function backend(opts: { since: number | null; briefing?: DoppelBriefing | null }) {
  invoke.mockImplementation(async (cmd: unknown) => {
    if (cmd === "doppel_briefing_since") return opts.since;
    if (cmd === "doppel_briefing") return opts.briefing ?? null;
    return null;
  });
}

describe("<DoppelRoot> while you were away", () => {
  it("tells the backend when the window loses and regains focus", async () => {
    backend({ since: null });
    render(() => <DoppelRoot />);
    invoke.mockClear();
    window.dispatchEvent(new Event("blur"));
    await waitFor(() => expect(called("doppel_presence")).toEqual([{ focused: false }]));
    window.dispatchEvent(new Event("focus"));
    await waitFor(() =>
      expect(called("doppel_presence")).toEqual([{ focused: false }, { focused: true }]),
    );
    // When the user left is asked before the return is reported.
    const order = invoke.mock.calls.map((c) => c[0]);
    expect(order.indexOf("doppel_briefing_since")).toBeLessThan(
      order.lastIndexOf("doppel_presence"),
    );
  });

  it("shows one briefing on coming back after a long absence, reward first", async () => {
    __setDoppelViewForTests(view({ items: [item({ kind: "risk", title: "CI is red on main" })] }));
    const b = briefing({
      handled: [
        {
          projectSlug: "p",
          id: "h1",
          title: "Bump tauri for the CSP fix",
          kind: "risk",
          status: "done",
        },
      ],
      raised: [
        {
          projectSlug: "p",
          id: "ab12cd",
          title: "CI is red on main",
          kind: "risk",
          status: "open",
        },
      ],
    });
    backend({ since: b.sinceMs, briefing: b });
    render(() => <DoppelRoot />);
    window.dispatchEvent(new Event("focus"));
    await waitFor(() =>
      expect(toast.mock.calls.filter((c) => c[1]?.id === "doppel-briefing")).toHaveLength(1),
    );
    expect(called("doppel_briefing")).toEqual([{ projectSlug: null, sinceMs: b.sinceMs }]);
    expect(doppelBriefing()).toEqual(b);
    expect(doppelReaction()?.kind).toBe("cheer");
    // Focus flickering again does not repeat it for the same absence.
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("focus"));
    await new Promise((r) => setTimeout(r, 0));
    expect(toast.mock.calls.filter((c) => c[1]?.id === "doppel-briefing")).toHaveLength(1);

    cleanup();
    render(() => <DoppelBriefingToast briefing={b} toastId="b" />);
    const shown = screen.getByTestId("doppel-briefing-toast");
    expect(shown.textContent).toContain("While you were away · 1h");
    const handled = screen.getByTestId("doppel-briefing-handled");
    const needs = screen.getByTestId("doppel-briefing-needs");
    // What it handled comes before what needs you.
    expect(handled.compareDocumentPosition(needs) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(handled.textContent).toContain("Handled 1");
    expect(needs.textContent).toContain("1 new needs you");
    expect(screen.getByTestId("doppel-briefing-checked").textContent).toBe(
      "Checked pull requests, CI and issues.",
    );
    expect(screen.getByTestId("doppel-briefing-cost").textContent).toBe("12 looks · $0.04");
    // The card that needs you carries its one action.
    expect(screen.getByTestId("doppel-briefing-action").textContent).toBe(
      "Investigate · read-only",
    );
    const open = screen.getByTestId("doppel-briefing-open");
    expect(open.textContent).toBe("Open chat");
    await fireEvent.click(open);
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false });
  });

  it("says nothing for a short absence", async () => {
    backend({ since: NOW_MS - 60_000, briefing: briefing() });
    render(() => <DoppelRoot />);
    window.dispatchEvent(new Event("focus"));
    await new Promise((r) => setTimeout(r, 0));
    expect(called("doppel_briefing")).toHaveLength(0);
  });

  it("shows what doppel followed under each project, and a duty alone is worth a toast", async () => {
    const duty = (over: Partial<DoppelBriefing["duties"][number]>) => ({
      projectSlug: "p",
      id: "d1",
      kind: "verify" as const,
      state: "done" as const,
      title: "cargo test on main",
      result: "CI ran it and passed.",
      sinceMs: NOW_MS - 3600_000,
      standing: false,
      ...over,
    });
    const b = briefing({
      looks: 0,
      checked: [],
      costMicros: 0,
      duties: [
        duty({}),
        duty({ id: "d2", title: "typos on main", result: "You marked it done." }),
        duty({ id: "d3", title: "bun run lint on main", result: "CI ran it and passed." }),
        duty({
          projectSlug: "q",
          id: "c1",
          kind: "condition",
          state: "open",
          title: "CI build is failing on main",
          result: null,
          sinceMs: NOW_MS - 2 * 3600_000,
          standing: true,
        }),
      ],
    });
    backend({ since: b.sinceMs, briefing: b });
    render(() => <DoppelRoot />);
    window.dispatchEvent(new Event("focus"));
    await waitFor(() =>
      expect(toast.mock.calls.filter((c) => c[1]?.id === "doppel-briefing")).toHaveLength(1),
    );
    cleanup();
    render(() => <DoppelBriefingToast briefing={b} toastId="b" />);
    const groups = screen.getAllByTestId("doppel-briefing-duties");
    expect(groups.map((g) => g.dataset.project)).toEqual(["p", "q"]);
    // The toast keeps two lines a project.
    expect(groups[0]!.textContent).toBe(
      `${PROJECT.name}cargo test on main: CI ran it and passed.typos on main: You marked it done.and 1 more`,
    );
    expect(groups[1]!.textContent).toBe(`${OTHER.name}CI build is failing on main, since 2h`);
  });

  it.each([
    ["it looked and nothing needed you", briefing()],
    ["it did nothing at all", briefing({ looks: 0, checked: [], costMicros: 0 })],
    [
      "all it handled was what you dismissed",
      briefing({
        handled: [
          { projectSlug: "p", id: "h1", title: "Noise", kind: "risk", status: "dismissed" },
        ],
      }),
    ],
  ])("stays silent when %s while you were away", async (_name, quiet) => {
    backend({ since: quiet.sinceMs, briefing: quiet });
    render(() => <DoppelRoot />);
    window.dispatchEvent(new Event("focus"));
    await waitFor(() => expect(called("doppel_briefing")).toHaveLength(1));
    await new Promise((r) => setTimeout(r, 0));
    expect(toast.mock.calls.filter((c) => c[1]?.id === "doppel-briefing")).toHaveLength(0);
    // Not in the chat either.
    expect(doppelBriefing()).toBeNull();
  });

  it("says first that raum was closed, in a briefing that is shown anyway", async () => {
    const at = (h: number, m = 0) => new Date(2026, 11, 3, h, m).getTime();
    const b = briefing({
      sinceMs: at(1),
      untilMs: at(10),
      looks: 0,
      checked: [],
      costMicros: 0,
      raised: [{ projectSlug: "p", id: "r1", title: "CI is red", kind: "risk", status: "open" }],
      closed: [{ fromMs: at(2), toMs: at(8, 30) }],
    });
    backend({ since: b.sinceMs, briefing: b });
    render(() => <DoppelRoot />);
    window.dispatchEvent(new Event("focus"));
    await waitFor(() =>
      expect(toast.mock.calls.filter((c) => c[1]?.id === "doppel-briefing")).toHaveLength(1),
    );
    const options = toast.mock.calls.find((c) => c[1]?.id === "doppel-briefing")![1];
    expect(options.duration).toBeGreaterThanOrEqual(10_000);
    cleanup();
    render(() => <DoppelBriefingToast briefing={b} toastId="b" />);
    const view = screen.getByTestId("doppel-briefing");
    const closed = screen.getByTestId("doppel-briefing-closed");
    expect(view.firstElementChild).toBe(closed);
    expect(closed.textContent).toBe(
      "raum was closed from 02:00 to 08:30; nothing was watched then.",
    );
  });

  it("says nothing about raum being closed when nothing else happened", async () => {
    const quiet = briefing({
      looks: 0,
      checked: [],
      costMicros: 0,
      closed: [{ fromMs: NOW_MS - DOPPEL_AWAY_MS, toMs: NOW_MS - 1000 }],
    });
    backend({ since: quiet.sinceMs, briefing: quiet });
    render(() => <DoppelRoot />);
    window.dispatchEvent(new Event("focus"));
    await waitFor(() => expect(called("doppel_briefing")).toHaveLength(1));
    await new Promise((r) => setTimeout(r, 0));
    expect(toast.mock.calls.filter((c) => c[1]?.id === "doppel-briefing")).toHaveLength(0);
    expect(doppelBriefing()).toBeNull();
  });
});

describe("<DoppelRoot> first look", () => {
  it("looks at a project it has never looked at, once, and presents what it found", async () => {
    localStorage.clear();
    __resetDoppelForTests();
    const found = item({ kind: "risk", watch: "ci", title: "CI is red on main" });
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_run_now") {
        // The look ran: the next fetch has its result.
        __setDoppelViewForTests(
          view({
            items: [found],
            lastRun: {
              atMs: 1,
              strong: false,
              model: "m",
              durationMs: 1,
              outcome: "changed",
              added: 1,
              resolved: 0,
            },
          }),
        );
        return null;
      }
      if (cmd === "doppel_get") return null;
      return null;
    });
    __setDoppelViewForTests(view());
    render(() => <DoppelRoot />);
    await waitFor(() =>
      expect(called("doppel_run_now")).toEqual([{ projectSlug: "p", firstLook: true }]),
    );
    await waitFor(() => expect(toast.mock.calls.some((c) => c[1]?.id === "doppel-new")).toBe(true));
    expect(doppelReaction()?.kind).toBe("perk");
    // Never twice, even when the view comes back without a look.
    __setDoppelViewForTests(view({ items: [found] }));
    await new Promise((r) => setTimeout(r, 0));
    expect(called("doppel_run_now")).toHaveLength(1);
    expect(localStorage.getItem("raum:doppel-first-look:p")).toBe("1");

    cleanup();
    const last = toast.mock.calls
      .filter((c) => c[1]?.id === "doppel-new")
      .at(-1)![0] as () => unknown;
    render(() => <>{last()}</>);
    expect(screen.getByTestId("doppel-first-look").textContent).toContain(
      "doppel had a first look at Project",
    );
    expect(screen.getByTestId("doppel-first-look-text").textContent).toContain(
      "Found 1 thing nobody is handling.",
    );
    expect(screen.getByTestId("doppel-first-look-primary").textContent).toBe(
      "Investigate · read-only",
    );
    const open = screen.getByTestId("doppel-first-look-open");
    expect(open.textContent).toBe("Open chat");
    await fireEvent.click(open);
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false });
  });

  it("waits for a look that was already running before presenting it", async () => {
    const found = item({ kind: "risk", watch: "ci", title: "CI is red on main" });
    localStorage.clear();
    __resetDoppelForTests();
    invoke.mockImplementation(async (cmd: unknown) => {
      // A heartbeat got there first: "look now" returns while it still runs.
      if (cmd === "doppel_run_now") __setDoppelViewForTests(view({ running: true }));
      return null;
    });
    __setDoppelViewForTests(view());
    render(() => <DoppelRoot />);
    await waitFor(() => expect(called("doppel_run_now")).toHaveLength(1));
    await new Promise((r) => setTimeout(r, 50));
    expect(toast.mock.calls.some((c) => c[1]?.id === "doppel-new")).toBe(false);
    __setDoppelViewForTests(view({ running: false, items: [found] }));
    await waitFor(
      () => expect(toast.mock.calls.some((c) => c[1]?.id === "doppel-new")).toBe(true),
      { timeout: 3000 },
    );
    expect(doppelReaction()?.kind).toBe("perk");
  });

  it("says nothing when the first look found nothing", async () => {
    localStorage.clear();
    __resetDoppelForTests();
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_run_now") {
        __setDoppelViewForTests(view({ checkedAtMs: { ci: Date.now() } }));
      }
      return null;
    });
    __setDoppelViewForTests(view());
    render(() => <DoppelRoot />);
    await waitFor(() => expect(called("doppel_run_now")).toHaveLength(1));
    await new Promise((r) => setTimeout(r, 50));
    expect(toast.mock.calls.some((c) => c[1]?.id === "doppel-new")).toBe(false);
    expect(doppelReaction()).toBeNull();
  });

  it("only looks at the active project, and not while doppel is off or paused", async () => {
    localStorage.clear();
    __resetDoppelForTests();
    __setDoppelViewForTests(view({ projectSlug: "q" }));
    __setDoppelViewForTests(view({ projectSlug: "p", paused: true }));
    render(() => <DoppelRoot />);
    await new Promise((r) => setTimeout(r, 0));
    expect(called("doppel_run_now")).toHaveLength(0);
  });
});

describe("<DoppelRoot> fixes doppel starts on its own", () => {
  const started = (auto: boolean) => ({
    projectSlug: "p",
    itemId: "ab12cd",
    sessionId: "raum-codex-7",
    worktreePath: "/wt",
    branch: "doppel/retry-test-1a2b",
    auto,
  });

  it("points the agent on its way, clicked or on its own", async () => {
    __setDoppelViewForTests(view({ items: [item()] }));
    render(() => <DoppelRoot />);
    await waitFor(() => expect(listeners.has("doppel-fix-started")).toBe(true));
    expect(doppelReaction()).toBeNull();
    listeners.get("doppel-fix-started")!({ payload: started(false) });
    expect(doppelReaction()?.kind).toBe("send");
    const first = doppelReaction();
    listeners.get("doppel-fix-started")!({ payload: started(true) });
    // A fresh reaction each time, so the second plays too.
    expect(doppelReaction()).not.toBe(first);
    expect(doppelReaction()?.kind).toBe("send");
  });

  it("says so once, with the way to watch it; a clicked fix needs no toast", async () => {
    __setDoppelViewForTests(
      view({ items: [item({ status: "claimed", claimedBy: "raum-codex-7" })] }),
    );
    render(() => <DoppelRoot />);
    await waitFor(() => expect(listeners.has("doppel-fix-started")).toBe(true));
    listeners.get("doppel-fix-started")!({ payload: started(false) });
    await new Promise((r) => setTimeout(r, 0));
    expect(toast.mock.calls.some((c) => c[1]?.id === "doppel-fix")).toBe(false);
    listeners.get("doppel-fix-started")!({ payload: started(true) });
    await waitFor(() => expect(toast.mock.calls.some((c) => c[1]?.id === "doppel-fix")).toBe(true));
    expect(called("doppel_get")).toContainEqual({ projectSlug: "p" });
  });

  it("names the card and the branch, and says when the session is gone", async () => {
    __setDoppelViewForTests(
      view({ items: [item({ status: "claimed", claimedBy: "raum-codex-7", dispatched: true })] }),
    );
    render(() => <DoppelFixToast started={started(true)} toastId="f" />);
    const shown = screen.getByTestId("doppel-fix-toast");
    expect(shown.textContent).toContain("doppel started a fix on its own");
    expect(shown.textContent).toContain("Project · Cover the retry path with a test");
    expect(shown.textContent).toContain("doppel/retry-test-1a2b");
    await fireEvent.click(screen.getByTestId("doppel-fix-show"));
    expect(shown.textContent).toContain("That session is no longer running.");
  });
});

it("returns to doppel settings and clears only its onboarding flags after a reset", async () => {
  localStorage.setItem("raum:doppel-intro-read", "1");
  localStorage.setItem("raum:keep", "1");
  invoke.mockImplementation(async (cmd: unknown) => (cmd === "doppel_reset_result" ? true : null));
  const opened = vi.fn();
  window.addEventListener("raum:open-settings", opened, { once: true });
  render(() => <DoppelRoot />);
  await waitFor(() => expect(opened).toHaveBeenCalledOnce());
  expect(opened.mock.calls[0][0].detail.section).toBe("doppel");
  expect(localStorage.getItem("raum:doppel-first-look:p")).toBeNull();
  expect(localStorage.getItem("raum:doppel-intro-read")).toBeNull();
  expect(localStorage.getItem("raum:keep")).toBe("1");
});
