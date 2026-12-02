/**
 * The real `TerminalPane` inside the grid while its pane is hidden and
 * parked: it stays mounted, keeps answering its session's events, recovers a
 * lost bridge only once it is shown, and never sends a size it did not
 * measure.
 */
import { cleanup, render, screen } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({
  invokes: [] as Array<{ cmd: string; args: Record<string, unknown> }>,
  listeners: new Map<string, Array<(ev: { payload: unknown }) => void>>(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string, args: Record<string, unknown> = {}) => {
    h.invokes.push({ cmd, args });
    switch (cmd) {
      case "terminal_reattach": {
        const inner = args.args as { session_id: string };
        return Promise.resolve({ sessionId: inner.session_id, historyStatus: "live-bridge" });
      }
      case "agent_state":
        return Promise.resolve(null);
      default:
        return Promise.resolve({ harnesses: [] });
    }
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  emit: vi.fn(() => Promise.resolve()),
  listen: vi.fn((event: string, handler: (ev: { payload: unknown }) => void) => {
    h.listeners.set(event, [...(h.listeners.get(event) ?? []), handler]);
    return Promise.resolve(() => {
      h.listeners.set(
        event,
        (h.listeners.get(event) ?? []).filter((entry) => entry !== handler),
      );
    });
  }),
}));

vi.mock("../lib/keymapContext", () => ({
  useKeymap: () => ({
    register: () => () => undefined,
    accelerator: () => undefined,
  }),
}));

// Boot orchestration, not under test: release every pane immediately.
vi.mock("../lib/rehydrateGate", () => ({
  awaitSessionReady: () => Promise.resolve(),
}));

import { TerminalGrid } from "./terminal-grid";
import { PARK_HIDDEN_AFTER_MS } from "./terminal-grid/surfaces";
import {
  __resetRuntimeLayoutForTests,
  LAYOUT_UNIT,
  setRuntimeLayout,
} from "../stores/runtimeLayoutStore";
import {
  __resetProjectStoreForTests,
  setActiveProjectSlug,
  setProjects,
} from "../stores/projectStore";
import { __resetTerminalStoreForTests, setTerminals } from "../stores/terminalStore";
import { __resetProjectionCacheForTests } from "../lib/scopedProjection";
import { setCrossProjectViewMode } from "./top-row";
import { calculateTerminalDimensions } from "../lib/terminalFont";

const BOX = { width: 800, height: 480 };

function emit(event: string, payload: unknown): void {
  for (const handler of h.listeners.get(event) ?? []) handler({ payload });
}

function reattaches(sessionId: string): Array<Record<string, unknown>> {
  return h.invokes
    .filter((c) => c.cmd === "terminal_reattach")
    .map((c) => c.args.args as Record<string, unknown>)
    .filter((args) => args.session_id === sessionId);
}

function project(slug: string, name: string) {
  return {
    slug,
    name,
    color: "#888888",
    sigil: name[0],
    rootPath: `/tmp/${slug}`,
    inRepoSettings: false,
    hasRaumToml: false,
    hidden: false,
  };
}

describe("a parked pane's TerminalPane", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    h.invokes.length = 0;
    h.listeners.clear();
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
      setTimeout(() => cb(0), 0),
    );
    vi.stubGlobal("cancelAnimationFrame", (id: number) => clearTimeout(id));
    // A pane has a box while its surface is laid out; a hidden surface
    // (`display: none`) has none, as in the browser.
    const box = (size: number) =>
      function (this: HTMLElement): number {
        return this.closest('[style*="display: none"]') ? 0 : size;
      };
    for (const prop of ["clientWidth", "offsetWidth"]) {
      Object.defineProperty(HTMLElement.prototype, prop, {
        configurable: true,
        get: box(BOX.width),
      });
    }
    for (const prop of ["clientHeight", "offsetHeight"]) {
      Object.defineProperty(HTMLElement.prototype, prop, {
        configurable: true,
        get: box(BOX.height),
      });
    }
    setCrossProjectViewMode(null);
    __resetRuntimeLayoutForTests();
    __resetProjectionCacheForTests();
    __resetProjectStoreForTests();
    __resetTerminalStoreForTests();
    setProjects([project("alpha", "Alpha"), project("beta", "Beta")]);
    setActiveProjectSlug("alpha");
    setRuntimeLayout([
      {
        id: "cell-alpha",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT,
        h: LAYOUT_UNIT,
        kind: "codex",
        projectSlug: "alpha",
        activeTabId: "tab-alpha",
        tabs: [{ id: "tab-alpha", sessionId: "session-alpha" }],
      },
      {
        id: "cell-beta",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT,
        h: LAYOUT_UNIT,
        kind: "codex",
        projectSlug: "beta",
        activeTabId: "tab-beta",
        tabs: [{ id: "tab-beta", sessionId: "session-beta" }],
      },
    ]);
    setTerminals(
      ["alpha", "beta"].map((slug, i) => ({
        session_id: `session-${slug}`,
        project_slug: slug,
        worktree_id: null,
        kind: "codex" as const,
        created_unix: i + 1,
      })),
    );
  });

  afterEach(() => {
    cleanup();
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  async function bootAndPark(): Promise<void> {
    render(() => <TerminalGrid />);
    await vi.advanceTimersByTimeAsync(1000);
    // Both panes attach at boot; beta (another project's, never shown) has
    // no box, so it names no size and tmux keeps its own.
    expect(reattaches("session-alpha")).toHaveLength(1);
    expect(reattaches("session-beta")).toHaveLength(1);
    expect(Object.keys(reattaches("session-beta")[0])).not.toContain("cols");
    await vi.advanceTimersByTimeAsync(PARK_HIDDEN_AFTER_MS);
  }

  it("recovers a lost bridge only once it is shown, at the size it measured then", async () => {
    await bootAndPark();

    // The tmux control clients drop: every bridge is lost.
    emit("terminal:bridge-lost", { sessionId: "session-alpha", exitCode: null });
    emit("terminal:bridge-lost", { sessionId: "session-beta", exitCode: null });
    await vi.advanceTimersByTimeAsync(3000);
    // The shown pane recovers at once, the parked one does not.
    expect(reattaches("session-alpha")).toHaveLength(2);
    expect(reattaches("session-beta")).toHaveLength(1);

    setActiveProjectSlug("beta");
    await vi.advanceTimersByTimeAsync(1000);
    const recovered = reattaches("session-beta");
    expect(recovered).toHaveLength(2);
    const size = calculateTerminalDimensions(BOX.width, BOX.height, 13);
    expect([recovered[1].cols, recovered[1].rows]).toEqual([size.cols, size.rows]);
    // Showing a parked pane needs no reattach of its own: one recovery only.
    await vi.advanceTimersByTimeAsync(3000);
    expect(reattaches("session-beta")).toHaveLength(2);
  });

  it("keeps its session's exit while parked and shows it when it comes back", async () => {
    await bootAndPark();

    emit("terminal:process-exited", { sessionId: "session-beta", exitCode: 0 });
    setActiveProjectSlug("beta");
    await vi.advanceTimersByTimeAsync(100);

    expect(screen.getByText("Exited cleanly")).toBeTruthy();
    // A pane whose session exited does not reattach on show.
    expect(reattaches("session-beta")).toHaveLength(1);
  });
});
