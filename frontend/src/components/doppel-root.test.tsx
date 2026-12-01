/**
 * Doppel's always-on parts: they live at the app root, so the shortcut and
 * the arrival toast work whatever the sidebar is doing; the toast carries
 * the card and only interrupts for what is worth it.
 */
import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { onMount } from "solid-js";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
const toast = vi.fn();
const dismiss = vi.fn();
vi.mock("solid-sonner", () => ({
  toast: Object.assign((...a: unknown[]) => toast(...a), {
    dismiss: (...a: unknown[]) => dismiss(...a),
  }),
}));

import { DoppelRoot, DoppelToast } from "./doppel-root";
import {
  __resetDoppelForTests,
  __setDoppelViewForTests,
  doppelInbox,
  openDoppelInbox,
} from "../lib/doppel";
import { doppelItem as item, doppelViewFixture as view } from "../lib/doppel.testkit";
import { KeymapProvider, useKeymap } from "../lib/keymapContext";
import { setSidebarHidden, sidebarHidden } from "../lib/sidebarVisibility";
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
});

afterEach(() => {
  cleanup();
  __resetDoppelForTests();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
  toast.mockClear();
  dismiss.mockClear();
  setSidebarHidden(false);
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

  it("only lights the dot for ideas, plans and loose ends", async () => {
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

  it("toasts Doppel answering you, not its own notes", async () => {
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

  it("stays quiet while the inbox is open", async () => {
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
    expect(screen.getByTestId("doppel-toast-label").textContent).toBe("Doppel · ship · risk");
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
  it("opens the inbox on every project for a card from another project", async () => {
    setSidebarHidden(true);
    const there = item({ id: "ffffff", kind: "risk", watch: "deployments" });
    __setDoppelViewForTests(view({ projectSlug: "q", items: [there] }));
    render(() => (
      <DoppelToast pick={{ kind: "item", slug: "q", item: there, more: 1 }} toastId="t" />
    ));
    expect(screen.getByTestId("doppel-toast").textContent).toContain("Other");
    expect(screen.getByTestId("doppel-toast-label").textContent).toBe(
      "Doppel · operate · risk · +1 more",
    );
    await fireEvent.click(screen.getByTestId("doppel-toast-open"));
    expect(doppelInbox()).toEqual({ open: true, focusComposer: false, scope: "all" });
    expect(sidebarHidden()).toBe(false);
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
      "Doppel · re: Cover the retry path with a test",
    );
    expect(screen.getByTestId("doppel-toast-text").textContent).toBe("Investigation finished.");
    await fireEvent.click(screen.getByTestId("doppel-toast-open"));
    expect(doppelInbox()).toMatchObject({ open: true, scope: "project" });
  });
});

describe("<DoppelRoot> shortcut", () => {
  const Press: (p: { action: string }) => null = (p) => {
    const keymap = useKeymap();
    onMount(() => keymap.dispatch(p.action));
    return null;
  };

  it("opens the inbox with the cursor in the message box, even with the sidebar hidden", () => {
    setSidebarHidden(true);
    __setDoppelViewForTests(view());
    render(() => (
      <KeymapProvider initial={[]} initialDefaults={[]}>
        <DoppelRoot />
        <Press action="open-doppel" />
      </KeymapProvider>
    ));
    expect(doppelInbox()).toEqual({ open: true, focusComposer: true, scope: "project" });
    expect(sidebarHidden()).toBe(false);
  });

  it("does nothing before the active project's Doppel has loaded", () => {
    render(() => (
      <KeymapProvider initial={[]} initialDefaults={[]}>
        <DoppelRoot />
        <Press action="open-doppel" />
      </KeymapProvider>
    ));
    expect(doppelInbox().open).toBe(false);
  });
});
