/**
 * Doppel's face in the top row: its mood is Doppel's real state across
 * projects, the number of new things sits next to it, and it is the one way
 * in. Clicking it opens the glance (status, the one card that matters most
 * with its action, the last briefing, the inbox); the inbox opens in the same
 * popover.
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => undefined) }));

import { Doppel } from "./doppel";
import {
  __resetDoppelForTests,
  __setDoppelViewForTests,
  closeDoppelInbox,
  doppelInbox,
  openDoppelInbox,
  setDoppelBriefing,
} from "../lib/doppel";
import {
  doppelActivityFixture as activity,
  doppelItem as item,
  doppelViewFixture as view,
} from "../lib/doppel.testkit";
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
const OTHER: ProjectListItem = { ...PROJECT, slug: "q", name: "Other" };

const called = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);
const trigger = () => screen.getByTestId("doppel-trigger");
const mood = (el: Element) =>
  el.querySelector('[data-testid="doppel-figure"]')!.getAttribute("data-mood");

// The inbox is `lazy()`-loaded. Transforming it on first use can take longer
// than a `findBy` waits on a busy machine, so the first test to open it
// failed at random. Load it once up front; each test then only measures the
// inbox opening, not the module being built.
beforeAll(async () => {
  await import("./doppel-inbox");
});

beforeEach(() => {
  // Copies: the store writes through to the objects it is given.
  setProjects([{ ...PROJECT }, { ...OTHER }]);
  setActiveProjectSlug("p");
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  if (sidebarHidden()) toggleSidebarHidden();
});

describe("<Doppel> the face", () => {
  it("is there before anything has loaded, calm", () => {
    render(() => <Doppel />);
    expect(trigger().getAttribute("aria-label")).toBe("Doppel: nothing to watch yet");
    expect(mood(trigger())).toBe("idle");
    expect(screen.queryByTestId("doppel-unseen")).toBeNull();
  });

  it("wears Doppel's state as a mood", () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    expect(mood(trigger())).toBe("idle");
    __setDoppelViewForTests(view({ running: true }));
    expect(trigger().dataset.presence).toBe("thinking");
    expect(mood(trigger())).toBe("thinking");
    __setDoppelViewForTests(view({ paused: true }));
    expect(mood(trigger())).toBe("asleep");
    __setDoppelViewForTests(view({ enabled: false }));
    expect(trigger().dataset.presence).toBe("off");
    expect(mood(trigger())).toBe("asleep");
    expect(trigger().className).toContain("text-foreground-dim");
  });

  it("perks up for something new, also while it is busy, and shows how many", () => {
    __setDoppelViewForTests(view({ unseen: 2, running: true }));
    __setDoppelViewForTests(view({ projectSlug: "q", unseen: 1 }));
    render(() => <Doppel />);
    expect(trigger().dataset.presence).toBe("attention");
    expect(mood(trigger())).toBe("attention");
    // The count is the one coloured mark; the face itself only brightens.
    const count = screen.getByTestId("doppel-unseen");
    expect(count.textContent).toBe("3");
    expect(count.className).toContain("text-info");
    expect(trigger().getAttribute("aria-label")).toBe(
      "Doppel: 2 new · checking… · 1 new in other projects",
    );
  });

  it("wears what Doppel is doing, unless something new is waiting", () => {
    __setDoppelViewForTests(view({ activity: [activity("studying")] }));
    render(() => <Doppel />);
    expect(trigger().dataset.presence).toBe("thinking");
    expect(mood(trigger())).toBe("reading");
    __setDoppelViewForTests(view({ activity: [activity("scouting", { detail: "tokio" })] }));
    expect(mood(trigger())).toBe("searching");
    expect(trigger().getAttribute("aria-label")).toBe("Doppel: researching tokio…");
    __setDoppelViewForTests(view({ activity: [activity("probing")] }));
    expect(mood(trigger())).toBe("watching");
    __setDoppelViewForTests(view({ activity: [activity("answering")] }));
    expect(mood(trigger())).toBe("thinking");
    // Something new wins in the top row, so the count reads.
    __setDoppelViewForTests(view({ unseen: 1, activity: [activity("studying")] }));
    expect(mood(trigger())).toBe("attention");
    expect(screen.getByTestId("doppel-unseen").textContent).toBe("1");
  });

  it("shows work in another project too", () => {
    __setDoppelViewForTests(view());
    __setDoppelViewForTests(view({ projectSlug: "q", activity: [activity("ideas")] }));
    render(() => <Doppel />);
    expect(mood(trigger())).toBe("searching");
    // The line is about the active project.
    expect(trigger().getAttribute("aria-label")).toBe("Doppel: all quiet");
  });

  it("speaks for every visible project, not hidden ones", () => {
    setProjects([{ ...PROJECT }, { ...OTHER, hidden: true }]);
    __setDoppelViewForTests(view());
    __setDoppelViewForTests(view({ projectSlug: "q", unseen: 4 }));
    render(() => <Doppel />);
    expect(screen.queryByTestId("doppel-unseen")).toBeNull();
  });

  it("names the one card that needs you, and says when it cannot see or holds back", () => {
    __setDoppelViewForTests(view({ unseen: 1, items: [item({ title: "Fix the red CI" })] }));
    render(() => <Doppel />);
    expect(trigger().getAttribute("aria-label")).toBe("Doppel: Fix the red CI (1 new)");
    cleanup();
    __setDoppelViewForTests(view({ blind: { ci: "gh is not signed in", issues: "rate-limited" } }));
    render(() => <Doppel />);
    expect(trigger().getAttribute("aria-label")).toBe("Doppel: all quiet · can't see 2 checks");
    cleanup();
    __setDoppelViewForTests(view({ backingOff: true, planUsedPercent: 91 }));
    render(() => <Doppel />);
    expect(trigger().getAttribute("aria-label")).toBe(
      "Doppel: all quiet · holding back (plan 91% used)",
    );
  });
});

describe("<Doppel> the glance", () => {
  it("opens from the face with the status, the preview tag and what all clear covers", async () => {
    __setDoppelViewForTests(view({ checkedAtMs: { ci: Date.now() } }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const glance = await screen.findByTestId("doppel-glance");
    expect(doppelInbox()).toMatchObject({ open: true, mode: "glance" });
    expect(within(glance).getByTestId("doppel-status").textContent).toBe("all quiet");
    expect(within(glance).getByTestId("doppel-preview").textContent).toBe("Preview");
    expect(within(glance).getByTestId("doppel-glance-clear").textContent).toBe(
      "All clear · checked CI just now",
    );
    // No fake ping: the face only reacts to what Doppel does.
    expect(within(glance).queryByText("Ping")).toBeNull();
  });

  it("shows what Doppel is doing under the figure, even with something new waiting", async () => {
    __setDoppelViewForTests(
      view({
        unseen: 1,
        items: [item({ title: "Fix the red CI" })],
        activity: [
          activity("studying", { detail: "reading 31 chats", startedAtMs: Date.now() - 12_000 }),
        ],
      }),
    );
    render(() => <Doppel />);
    expect(mood(trigger())).toBe("attention");
    await fireEvent.click(trigger());
    const glance = await screen.findByTestId("doppel-glance");
    expect(mood(glance)).toBe("reading");
    // Elapsed from when it started (a slow run may tick once more).
    expect(within(glance).getByTestId("doppel-activity").textContent).toMatch(
      /^studying the project — reading 31 chats… · 1[23]s$/,
    );
    // Said once: the status line leaves it out.
    expect(within(glance).getByTestId("doppel-status").textContent).toBe("Fix the red CI");
    expect(trigger().getAttribute("aria-label")).toBe(
      "Doppel: Fix the red CI · studying the project — reading 31 chats… (1 new)",
    );
  });

  it("names the project when the work is in another one, and is quiet when there is none", async () => {
    __setDoppelViewForTests(view());
    __setDoppelViewForTests(
      view({
        projectSlug: "q",
        activity: [activity("researching", { itemId: "x", startedAtMs: 0 })],
      }),
    );
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const glance = await screen.findByTestId("doppel-glance");
    expect(mood(glance)).toBe("searching");
    // No start time known (an older backend): no elapsed time either.
    expect(within(glance).getByTestId("doppel-activity").textContent).toBe(
      "Other · investigating…",
    );
    closeDoppelInbox();
    cleanup();
    __resetDoppelForTests();
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    await screen.findByTestId("doppel-glance");
    expect(screen.queryByTestId("doppel-activity")).toBeNull();
  });

  it("leads with the single most important open card and its one action", async () => {
    __setDoppelViewForTests(
      view({
        unseen: 1,
        items: [
          item({ id: "aaaaaa", title: "An idea", watch: "ideas", kind: "next" }),
          item({ id: "bbbbbb", title: "CI is red on main", watch: "ci", kind: "risk" }),
        ],
      }),
    );
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const card = await screen.findByTestId("doppel-top-card");
    expect(card.textContent).toContain("ship · risk · +1 more");
    expect(card.textContent).toContain("CI is red on main");
    const action = within(card).getByTestId("doppel-glance-action");
    expect(action.textContent).toBe("Investigate · read-only");
    // Showing it is seeing it, as in the inbox.
    await waitFor(() =>
      expect(called("doppel_mark_seen")).toEqual([{ projectSlug: "p", itemIds: ["bbbbbb"] }]),
    );
    await fireEvent.click(action);
    await waitFor(() =>
      expect(called("doppel_research")).toEqual([{ projectSlug: "p", id: "bbbbbb" }]),
    );
  });

  it("names the project when the card comes from another one, and opens every project for it", async () => {
    __setDoppelViewForTests(view());
    __setDoppelViewForTests(
      view({ projectSlug: "q", items: [item({ kind: "risk", watch: "deployments" })] }),
    );
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const card = await screen.findByTestId("doppel-top-card");
    expect(card.textContent).toContain("Other · operate · risk");
    await fireEvent.click(screen.getByTestId("doppel-open-inbox"));
    expect(doppelInbox()).toMatchObject({ open: true, mode: "inbox", scope: "all" });
    await screen.findByTestId("doppel-panel");
  });

  it("gets out of the way once a session was started in front of you", async () => {
    __setDoppelViewForTests(view({ items: [item()] }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const action = await screen.findByTestId("doppel-glance-action");
    expect(action.textContent).toBe("Start a session here · opens a pane");
    await fireEvent.click(action);
    await waitFor(() => expect(doppelInbox().open).toBe(false));
    expect(called("doppel_item_started")).toHaveLength(1);
  });

  it("starts a fix through the backend and says where it went", async () => {
    invoke.mockImplementation(async (cmd: unknown) =>
      cmd === "doppel_fix"
        ? { sessionId: "raum-codex-1", worktreePath: "/wt", branch: "doppel/x" }
        : null,
    );
    __setDoppelViewForTests(view({ items: [item({ recommended: "fix", kind: "next" })] }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    await fireEvent.click(await screen.findByTestId("doppel-glance-action"));
    await waitFor(() =>
      expect(screen.getByTestId("doppel-hint").textContent).toContain("Started in the background"),
    );
    expect(called("doppel_fix")).toEqual([{ projectSlug: "p", id: "ab12cd" }]);
  });

  it("keeps the last briefing one click away", async () => {
    __setDoppelViewForTests(view());
    setDoppelBriefing({
      sinceMs: 0,
      untilMs: 2 * 3600_000,
      looks: 5,
      costMicros: 0,
      raised: [],
      handled: [],
      merged: [{ projectSlug: "p", number: 41, url: "https://x/41", title: "Bump tauri" }],
      checked: ["ci"],
      blind: [],
    });
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const line = await screen.findByTestId("doppel-glance-briefing");
    expect(line.textContent).toContain("While you were away (2h): handled 1");
    expect(within(line).queryByTestId("doppel-briefing")).toBeNull();
    await fireEvent.click(within(line).getByRole("button"));
    expect(within(line).getByTestId("doppel-briefing-handled").textContent).toContain(
      "PR #41 merged · Bump tauri",
    );
  });

  it("introduces itself once to someone who never saw the onboarding step", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const intro = await screen.findByTestId("doppel-intro");
    expect(intro.textContent).toContain("Doppel is on. It is a preview");
    expect(intro.textContent).toContain("waits for your click");
    await fireEvent.click(within(intro).getByText("Got it"));
    expect(screen.queryByTestId("doppel-intro")).toBeNull();
    closeDoppelInbox();
    cleanup();
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    await screen.findByTestId("doppel-glance");
    expect(screen.queryByTestId("doppel-intro")).toBeNull();
  });

  it("says first what the repository asks to run, since it blocks until answered", async () => {
    __setDoppelViewForTests(
      view({
        items: [item({ kind: "risk" })],
        sources: [
          {
            id: "custom.migrations",
            kind: "watch",
            label: "migrations",
            stage: "ship",
            origin: "repo",
            outsideWritten: true,
            status: "needs_consent",
            command: "ls migrations",
          },
        ],
      }),
    );
    render(() => <Doppel />);
    expect(mood(trigger())).toBe("attention");
    await fireEvent.click(trigger());
    const ask = await screen.findByTestId("doppel-glance-consent");
    expect(ask.textContent).toContain("The repository asks Doppel to run “migrations”.");
    expect(ask.textContent).toContain("Nothing runs until you allow it.");
    const card = screen.getByTestId("doppel-top-card");
    expect(ask.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    await fireEvent.click(screen.getByTestId("doppel-glance-review"));
    expect(doppelInbox()).toMatchObject({ open: true, mode: "inbox", scope: "project" });
    await screen.findByTestId("doppel-consent");
  });

  it("keeps app settings accessible while Doppel is off", async () => {
    __setDoppelViewForTests(view({ enabled: false }));
    const openSettings = vi.fn();
    render(() => <Doppel actions={[{ label: "Settings", onSelect: openSettings }]} />);
    await fireEvent.click(trigger());
    await fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    expect(doppelInbox().open).toBe(false);
    expect(openSettings).toHaveBeenCalledOnce();
  });

  it("offers only 'Turn on' while Doppel is off", async () => {
    __setDoppelViewForTests(view({ enabled: false }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    await fireEvent.click(await screen.findByText("Turn on"));
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
    expect(screen.queryByTestId("doppel-glance")).toBeNull();
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
  });

  it("says so when Doppel could not be turned on", async () => {
    invoke.mockImplementation(async (cmd: unknown) => {
      if (cmd === "doppel_set_enabled") throw "config.toml could not be parsed";
      return null;
    });
    __setDoppelViewForTests(view({ enabled: false }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    await fireEvent.click(await screen.findByText("Turn on"));
    expect((await screen.findByTestId("doppel-off-error")).textContent).toContain(
      "config.toml could not be parsed",
    );
  });
});

describe("<Doppel> the inbox", () => {
  it("never shows another project's inbox while the active one is loading", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    openDoppelInbox();
    expect((await screen.findByLabelText("Message Doppel")).getAttribute("placeholder")).toContain(
      "Project",
    );

    // Switched to a project whose view has not arrived yet.
    setActiveProjectSlug("q");
    openDoppelInbox();
    expect(await screen.findByTestId("doppel-inbox-loading")).toBeTruthy();
    expect(screen.queryByTestId("doppel-panel")).toBeNull();

    __setDoppelViewForTests(view({ projectSlug: "q" }));
    expect((await screen.findByLabelText("Message Doppel")).getAttribute("placeholder")).toContain(
      "Other",
    );
    expect(screen.queryByTestId("doppel-inbox-loading")).toBeNull();
  });

  it("opens in a popover as wide as the panel, not the primitive's default", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    openDoppelInbox();
    const popover = await screen.findByTestId("doppel-popover");
    // The popover primitive defaults to `w-72` (288px) with overflow hidden,
    // which would cut the 400px panel — and its menu — off.
    expect(popover.className).toContain("w-auto");
    expect(popover.className).not.toContain("w-72");
    expect(within(popover).getByLabelText("Doppel options")).toBeTruthy();
  });

  it("opens from the shared state with the cursor in the message box, sidebar or not", async () => {
    if (!sidebarHidden()) toggleSidebarHidden();
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
    // What the shortcut does, from the app root.
    openDoppelInbox({ focusComposer: true });
    await screen.findByTestId("doppel-panel");
    expect(document.activeElement).toBe(screen.getByLabelText("Message Doppel"));
    expect(sidebarHidden()).toBe(true);
    closeDoppelInbox();
    await waitFor(() => expect(screen.queryByTestId("doppel-panel")).toBeNull());
  });

  it("closes when its anchor goes away or the project changes, so it never pops up unasked", async () => {
    __setDoppelViewForTests(view());
    __setDoppelViewForTests(view({ projectSlug: "q" }));
    const r = render(() => <Doppel />);
    openDoppelInbox();
    setActiveProjectSlug("q");
    expect(doppelInbox().open).toBe(false);
    openDoppelInbox();
    r.unmount();
    expect(doppelInbox().open).toBe(false);
  });
});
