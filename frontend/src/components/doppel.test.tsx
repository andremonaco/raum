/**
 * doppel's face in the top row: its mood is doppel's real state across
 * projects, the number of new things sits next to it, and it is the one way
 * in. Clicking it opens the chat in a popover; switched off everywhere, the
 * popover says what doppel costs and offers to turn it on; with nothing to
 * watch yet, it says so. The chat itself is `doppel-chat.test.tsx`.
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
  DOPPEL_USAGE_DISCLAIMER,
  closeDoppelInbox,
  doppelInbox,
  openDoppelInbox,
} from "../lib/doppel";
import {
  doppelActivityFixture as activity,
  doppelItem as item,
  doppelViewFixture as view,
} from "../lib/doppel.testkit";
import { notifyGridPress } from "../lib/gridPress";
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
/** The project the chat is about: what is written in it goes there. */
const chatProject = () => screen.getByTestId("doppel-panel").dataset.project;

// The chat is `lazy()`-loaded. Transforming it on first use can take longer
// than a `findBy` waits on a busy machine, so the first test to open it
// failed at random. Load it once up front; each test then only measures the
// chat opening, not the module being built.
beforeAll(async () => {
  await import("./doppel-chat");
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
    expect(trigger().getAttribute("aria-label")).toBe("doppel: nothing to watch yet");
    expect(mood(trigger())).toBe("idle");
    expect(screen.queryByTestId("doppel-unseen")).toBeNull();
  });

  it("wears doppel's state as a mood", () => {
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
      "doppel: 2 new · checking… · 1 new in other projects",
    );
  });

  it("wears what doppel is doing, unless something new is waiting", () => {
    __setDoppelViewForTests(view({ activity: [activity("studying")] }));
    render(() => <Doppel />);
    expect(trigger().dataset.presence).toBe("thinking");
    expect(mood(trigger())).toBe("reading");
    __setDoppelViewForTests(view({ activity: [activity("scouting", { detail: "tokio" })] }));
    expect(mood(trigger())).toBe("searching");
    expect(trigger().getAttribute("aria-label")).toBe("doppel: researching tokio…");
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
    expect(trigger().getAttribute("aria-label")).toBe("doppel: all quiet");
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
    expect(trigger().getAttribute("aria-label")).toBe("doppel: Fix the red CI (1 new)");
    cleanup();
    __setDoppelViewForTests(view({ blind: { ci: "gh is not signed in", issues: "rate-limited" } }));
    render(() => <Doppel />);
    expect(trigger().getAttribute("aria-label")).toBe("doppel: all quiet · can't see 2 checks");
    cleanup();
    __setDoppelViewForTests(view({ backingOff: true, planUsedPercent: 91 }));
    render(() => <Doppel />);
    expect(trigger().getAttribute("aria-label")).toBe(
      "doppel: all quiet · holding back (plan 91% used)",
    );
  });
});

describe("<Doppel> the chat", () => {
  it("opens straight into the chat from the face", async () => {
    __setDoppelViewForTests(view({ checkedAtMs: { ci: Date.now() } }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const panel = await screen.findByTestId("doppel-panel");
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false });
    expect(screen.getByTestId("doppel-popover").dataset.mode).toBe("chat");
    expect(within(panel).getByTestId("doppel-status").textContent).toBe("all quiet");
    expect(within(panel).getByTestId("doppel-preview").textContent).toBe("Preview");
    expect(within(panel).getByTestId("doppel-receipt").textContent).toBe(
      "All clear · checked CI just now",
    );
    expect(chatProject()).toBe(PROJECT.slug);
    expect(screen.queryByTestId("doppel-off")).toBeNull();
    expect(screen.queryByTestId("doppel-nothing")).toBeNull();
  });

  it("speaks for every visible project doppel watches", async () => {
    __setDoppelViewForTests(view());
    __setDoppelViewForTests(view({ projectSlug: "q" }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const panel = await screen.findByTestId("doppel-panel");
    expect(within(panel).getByTestId("doppel-status").textContent).toBe("watching 2 projects");
    expect(within(panel).getByLabelText("Message doppel").getAttribute("placeholder")).toBe(
      "Message doppel… @ names a project",
    );
    closeDoppelInbox();
    cleanup();
    // A hidden project is left out, unless it is the one open.
    setProjects([{ ...PROJECT }, { ...OTHER, hidden: true }]);
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    expect((await screen.findByTestId("doppel-status")).textContent).toBe("all quiet");
  });

  it("never shows the previous project's chat while the active one's view is on its way", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    openDoppelInbox();
    await screen.findByTestId("doppel-panel");
    // Switched to a project whose view has not arrived yet (it may never):
    // the nothing screen, not a chat about the project before, and not a
    // "Loading" that might never end.
    setActiveProjectSlug("q");
    expect(doppelInbox().open).toBe(false);
    openDoppelInbox();
    expect(await screen.findByTestId("doppel-nothing")).toBeTruthy();
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
    expect(screen.queryByTestId("doppel-chat-loading")).toBeNull();

    // Its view arrives: the chat, about it.
    __setDoppelViewForTests(view({ projectSlug: "q" }));
    await screen.findByTestId("doppel-panel");
    expect(screen.queryByTestId("doppel-nothing")).toBeNull();
    expect(chatProject()).toBe("q");
    expect(doppelInbox().open).toBe(true);
  });

  it("opens in a popover as wide as the chat, not the primitive's default", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    openDoppelInbox();
    const popover = await screen.findByTestId("doppel-popover");
    // The popover primitive defaults to `w-72` (288px) with overflow hidden,
    // which would cut the 420px chat — and its menu — off.
    expect(popover.className).toContain("w-auto");
    expect(popover.className).not.toContain("w-72");
    expect(within(popover).getByLabelText("doppel settings")).toBeTruthy();
  });

  it("keeps the app's actions out of the chat: its header has one gear, to doppel's settings", async () => {
    __setDoppelViewForTests(view());
    const openSettings = vi.fn();
    const opened: unknown[] = [];
    const onOpen = (e: Event) => opened.push((e as CustomEvent).detail);
    window.addEventListener("raum:open-settings", onOpen);
    render(() => <Doppel actions={[{ label: "Settings", onSelect: openSettings }]} />);
    await fireEvent.click(trigger());
    const panel = await screen.findByTestId("doppel-panel");
    expect(screen.queryByRole("button", { name: "Settings" })).toBeNull();
    expect(within(panel).queryByRole("menuitem")).toBeNull();
    await fireEvent.click(within(panel).getByLabelText("doppel settings"));
    window.removeEventListener("raum:open-settings", onOpen);
    expect(opened).toEqual([{ section: "doppel" }]);
    expect(openSettings).not.toHaveBeenCalled();
    expect(doppelInbox().open).toBe(false);
  });

  it("opens from the shared state with the cursor in the message box, sidebar or not", async () => {
    if (!sidebarHidden()) toggleSidebarHidden();
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
    // What the shortcut does, from the app root.
    openDoppelInbox({ focusComposer: true });
    await screen.findByTestId("doppel-panel");
    expect(document.activeElement).toBe(screen.getByLabelText("Message doppel"));
    expect(sidebarHidden()).toBe(true);
    closeDoppelInbox();
    await waitFor(() => expect(screen.queryByTestId("doppel-panel")).toBeNull());
  });

  it("closes on a press anywhere outside it, in a terminal as on web UI", async () => {
    __setDoppelViewForTests(view());
    render(() => <Doppel />);
    // Kobalte listens for presses outside one tick after it opens.
    const listening = () => new Promise((resolve) => setTimeout(resolve, 0));
    await fireEvent.click(trigger());
    const panel = await screen.findByTestId("doppel-panel");
    await listening();

    // Inside the chat it stays.
    await fireEvent.pointerDown(panel);
    expect(doppelInbox().open).toBe(true);

    // The native grid's press never reaches the document; it reports it.
    notifyGridPress();
    expect(doppelInbox().open).toBe(false);

    await fireEvent.click(trigger());
    await screen.findByTestId("doppel-panel");
    await listening();
    await fireEvent.pointerDown(document.body);
    await waitFor(() => expect(doppelInbox().open).toBe(false));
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

describe("<Doppel> switched off", () => {
  it("says what doppel is and what it costs, and offers to turn it on or set a budget first", async () => {
    __setDoppelViewForTests(view({ enabled: false }));
    __setDoppelViewForTests(view({ projectSlug: "q", enabled: false }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    const off = await screen.findByTestId("doppel-off");
    expect(screen.getByTestId("doppel-popover").dataset.mode).toBe("off");
    expect(off.textContent).toContain("doppel is off.");
    expect(within(off).getByTestId("doppel-preview").textContent).toBe("Preview");
    expect(within(off).getByTestId("doppel-disclaimer").textContent).toBe(DOPPEL_USAGE_DISCLAIMER);
    expect(within(off).getByRole("button", { name: "Turn on" })).toBeTruthy();
    expect(within(off).getByRole("button", { name: "Set a budget first" })).toBeTruthy();
    // Not the chat: there is nothing it could have said.
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
  });

  it("is off only when it is off for every project", async () => {
    __setDoppelViewForTests(view({ enabled: false }));
    __setDoppelViewForTests(view({ projectSlug: "q" }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    await screen.findByTestId("doppel-panel");
    expect(screen.getByTestId("doppel-popover").dataset.mode).toBe("chat");
    expect(screen.queryByTestId("doppel-off")).toBeNull();
  });

  it("turns doppel on from there", async () => {
    __setDoppelViewForTests(view({ enabled: false }));
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    await fireEvent.click(await screen.findByText("Turn on"));
    expect(called("doppel_set_enabled")).toEqual([{ enabled: true }]);
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
  });

  it("opens Settings → doppel to set a budget first, without turning it on", async () => {
    const opened: unknown[] = [];
    const onOpen = (ev: Event) => opened.push((ev as CustomEvent).detail);
    window.addEventListener("raum:open-settings", onOpen);
    try {
      __setDoppelViewForTests(view({ enabled: false }));
      render(() => <Doppel />);
      await fireEvent.click(trigger());
      await fireEvent.click(await screen.findByRole("button", { name: "Set a budget first" }));
      expect(opened).toEqual([{ section: "doppel" }]);
      expect(doppelInbox().open).toBe(false);
      expect(called("doppel_set_enabled")).toEqual([]);
    } finally {
      window.removeEventListener("raum:open-settings", onOpen);
    }
  });

  it("says so when doppel could not be turned on", async () => {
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

  it("keeps the app's actions as buttons, since there is no chat menu", async () => {
    __setDoppelViewForTests(view({ enabled: false }));
    const openSettings = vi.fn();
    render(() => <Doppel actions={[{ label: "Settings", onSelect: openSettings }]} />);
    await fireEvent.click(trigger());
    await fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    expect(doppelInbox().open).toBe(false);
    expect(openSettings).toHaveBeenCalledOnce();
  });
});

describe("<Doppel> nothing to watch", () => {
  it("says so before any project's view has loaded, and keeps the app's actions", async () => {
    const openSettings = vi.fn();
    render(() => <Doppel actions={[{ label: "Settings", onSelect: openSettings }]} />);
    await fireEvent.click(trigger());
    const nothing = await screen.findByTestId("doppel-nothing");
    expect(nothing.textContent).toContain("Nothing for this project yet.");
    expect(screen.getByTestId("doppel-popover").dataset.mode).toBe("chat");
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
    expect(screen.queryByTestId("doppel-off")).toBeNull();
    await fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(openSettings).toHaveBeenCalledOnce();
    expect(doppelInbox().open).toBe(false);
  });

  it("says so with no project open, even while other projects are watched", async () => {
    __setDoppelViewForTests(view());
    __setDoppelViewForTests(view({ projectSlug: "q" }));
    setActiveProjectSlug(undefined);
    render(() => <Doppel />);
    await fireEvent.click(trigger());
    expect(await screen.findByTestId("doppel-nothing")).toBeTruthy();
    expect(screen.queryByTestId("doppel-panel")).toBeNull();
  });
});
