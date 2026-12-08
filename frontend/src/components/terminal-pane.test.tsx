import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Show, createSignal } from "solid-js";

/**
 * `<TerminalPane>`: the controller around a native terminal (`native/PLAN.md`,
 * contracts 7 and 9). The native grid draws the session's terminal; the pane
 * runs the session lifecycle (spawn / reattach / recovery / relaunch, sending
 * the size its box holds, never resizing tmux from the web), the lifecycle
 * overlays, and the find box and in-pane menu that drive the native terminal.
 *
 * The Tauri bridge is mocked and the host box is stubbed. The native grid's
 * state (search results, surface failures) is signals the tests set; its commands
 * are recorded like invokes.
 */

const h = vi.hoisted(() => {
  const hostBox = { width: 800, height: 480 };
  const invokes: Array<{ cmd: string; args: Record<string, unknown> }> = [];
  const listeners = new Map<string, Array<(ev: { payload: unknown }) => void>>();
  const grid = {
    setSearchResult: (_id: string, _result: { total: number; index: number } | null): void =>
      undefined,
    setSurfaceFailure: (_id: string, _failure: { reason: string } | null): void => undefined,
  };
  const state = {
    /** Stand-in for `terminal_respawn_dead`; null answers with a resume. */
    respawnDead: null as null | (() => Promise<unknown>),
    /** What `terminal_capture_text` answers. */
    captureText: [] as unknown[],
    /** Stand-in for `terminal_capture_text`; null answers `captureText`. */
    capture: null as null | (() => Promise<unknown>),
    /** Layout tabs closed by the test, as `cellId/tabId` (`isTabAlive`). */
    closedTabs: new Set<string>(),
    /** Stand-in for `terminal_reattach`; null reattaches. */
    reattach: null as null | (() => Promise<unknown>),
    /** Stand-in for `terminal_self_heal`; null answers `selfHealSessionId`. */
    selfHeal: null as null | (() => Promise<unknown>),
    /** Stand-in for `native_grid_replay_snapshot`; null answers true. */
    replay: null as null | (() => Promise<unknown>),
    /** Stand-in for `terminal_spawn`; null answers "sess-new". */
    spawn: null as null | (() => Promise<unknown>),
  };

  /** The attach slots (`attachScheduler.ts`): every priority asked for, how
   *  many are held, and grants held back while `hold` is set. */
  const slots = {
    asked: [] as number[],
    held: 0,
    hold: false,
    waiting: [] as Array<() => void>,
  };

  return {
    hostBox,
    slots,
    /** The id `terminal_self_heal` answers with (a provider replace). */
    selfHealSessionId: "sess-a",
    toastError: vi.fn(),
    invokes,
    listeners,
    grid,
    state,
  };
});

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(() => Promise.resolve()) }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((event: string, handler: (ev: { payload: unknown }) => void) => {
    const list = h.listeners.get(event) ?? [];
    list.push(handler);
    h.listeners.set(event, list);
    return Promise.resolve(() => {
      h.listeners.set(
        event,
        (h.listeners.get(event) ?? []).filter((entry) => entry !== handler),
      );
    });
  }),
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn((cmd: string, args: Record<string, unknown> = {}) => {
    h.invokes.push({ cmd, args });
    switch (cmd) {
      case "terminal_spawn":
        return h.state.spawn ? h.state.spawn() : Promise.resolve("sess-new");
      case "terminal_reattach": {
        if (h.state.reattach) return h.state.reattach();
        const inner = args.args as { session_id: string };
        return Promise.resolve({ sessionId: inner.session_id, historyStatus: "live-bridge" });
      }
      case "terminal_self_heal":
        if (h.state.selfHeal) return h.state.selfHeal();
        return Promise.resolve({ sessionId: h.selfHealSessionId, historyStatus: "live-bridge" });
      case "terminal_respawn_dead": {
        if (h.state.respawnDead) return h.state.respawnDead();
        const inner = args.args as { session_id: string };
        return Promise.resolve({ sessionId: inner.session_id, historyStatus: "provider-replay" });
      }
      case "config_get":
        return Promise.resolve({});
      case "terminal_list":
        return Promise.resolve([]);
      case "terminal_capture_text":
        return h.state.capture ? h.state.capture() : Promise.resolve(h.state.captureText);
      case "native_grid_replay_snapshot":
        return h.state.replay ? h.state.replay() : Promise.resolve(true);
      default:
        return Promise.resolve(null);
    }
  }),
}));
// Boot orchestration, not under test: release every pane immediately.
vi.mock("../lib/rehydrateGate", () => ({
  awaitSessionReady: () => Promise.resolve(),
}));
vi.mock("../lib/attachScheduler", () => ({
  acquireAttachSlot: (priority: number) =>
    new Promise<() => void>((resolve) => {
      h.slots.asked.push(priority);
      const grant = (): void => {
        h.slots.held += 1;
        let released = false;
        resolve(() => {
          if (released) return;
          released = true;
          h.slots.held -= 1;
        });
      };
      if (h.slots.hold) h.slots.waiting.push(grant);
      else grant();
    }),
}));
// The layout: every tab is there until a test closes it; no tab holds a
// session the pane spawns.
vi.mock("../stores/runtimeLayoutStore", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../stores/runtimeLayoutStore")>()),
  isTabAlive: (cellId: string, tabId: string) => !h.state.closedTabs.has(`${cellId}/${tabId}`),
  placedSessionIds: () => new Set<string>(),
}));
vi.mock("solid-sonner", () => ({
  toast: { success: vi.fn(), error: h.toastError },
}));
vi.mock("../lib/nativeGrid", async () => {
  const { createSignal: signal } = await import("solid-js");
  const [results, setResults] = signal<
    ReadonlyMap<string, { total: number; index: number } | null>
  >(new Map());
  const [surfaces, setSurfaces] = signal<ReadonlyMap<string, { reason: string } | null>>(new Map());
  h.grid.setSurfaceFailure = (id, failure) => setSurfaces((prev) => new Map(prev).set(id, failure));
  h.grid.setSearchResult = (id, result) => setResults((prev) => new Map(prev).set(id, result));
  return {
    NATIVE_PANE_CONTEXT_MENU_EVENT: "raum:native-pane-context-menu",
    nativeSearchResult: (id: string | null | undefined) =>
      id ? (results().get(id) ?? null) : null,
    nativeSurfaceFailure: (id: string | null | undefined) =>
      id ? (surfaces().get(id) ?? null) : null,
    nativeGridSearch: (sessionId: string, query: string, direction: number) => {
      h.invokes.push({ cmd: "native_grid_search", args: { sessionId, query, direction } });
    },
    nativeGridPerform: (sessionId: string, action: string) => {
      h.invokes.push({ cmd: "native_grid_perform", args: { sessionId, action } });
    },
  };
});

import { openUrl } from "@tauri-apps/plugin-opener";
import { TerminalPane } from "./terminal-pane";
import { __resetTabMenuForTests, openTabMenu, tabMenu } from "./terminal-grid/tab-menu-store";
import {
  LAYOUT_UNIT,
  __resetRuntimeLayoutForTests,
  setRuntimeLayout,
} from "../stores/runtimeLayoutStore";
import { __clearRegistryForTests, listTerminals } from "../lib/terminalRegistry";
import {
  calculateTerminalDimensions,
  nudgeTerminalFontSize,
  resetTerminalFontSize,
  terminalFontSize,
} from "../lib/terminalFont";

type ResizeCallback = (entries: Array<{ target: Element }>) => void;
const observerCallbacks = new Map<object, ResizeCallback>();
/** Each live observer and the elements it observes. */
const liveObservers = new Map<object, Set<Element>>();

class TestResizeObserver {
  constructor(cb: ResizeCallback) {
    observerCallbacks.set(this, cb);
  }
  observe(target: Element): void {
    const targets = liveObservers.get(this) ?? new Set<Element>();
    targets.add(target);
    liveObservers.set(this, targets);
  }
  unobserve(target: Element): void {
    liveObservers.get(this)?.delete(target);
  }
  disconnect(): void {
    liveObservers.delete(this);
  }
}

function fireResizeObservers(): void {
  for (const [o, targets] of liveObservers) {
    observerCallbacks.get(o)?.([...targets].map((target) => ({ target })));
  }
}

function calls(cmd: string): Array<Record<string, unknown>> {
  return h.invokes.filter((c) => c.cmd === cmd).map((c) => c.args);
}

function attachCalls(): number {
  return h.invokes.filter(
    (c) =>
      c.cmd === "terminal_spawn" ||
      c.cmd === "terminal_reattach" ||
      c.cmd === "terminal_respawn_dead" ||
      c.cmd === "terminal_self_heal",
  ).length;
}

function attachSize(args: Record<string, unknown>): { cols: unknown; rows: unknown } {
  const inner = args.args as { cols?: unknown; rows?: unknown };
  return { cols: inner.cols, rows: inner.rows };
}

/** What the pane's box holds at the current font size, as told to the device. */
function estimatedSize(): { cols: number; rows: number } {
  return calculateTerminalDimensions(h.hostBox.width, h.hostBox.height, 13);
}

function emit(event: string, payload: unknown): void {
  for (const handler of h.listeners.get(event) ?? []) handler({ payload });
}

/** Drain timers + microtasks: mount gates, rAF, attach round-trips. */
async function settle(ms = 1000): Promise<void> {
  await vi.advanceTimersByTimeAsync(ms);
}

describe("TerminalPane", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    liveObservers.clear();
    observerCallbacks.clear();
    h.invokes.length = 0;
    h.listeners.clear();
    h.state.respawnDead = null;
    h.state.captureText = [];
    h.state.capture = null;
    h.state.closedTabs.clear();
    h.state.reattach = null;
    h.state.selfHeal = null;
    h.state.replay = null;
    h.state.spawn = null;
    h.selfHealSessionId = "sess-a";
    h.slots.asked.length = 0;
    h.slots.held = 0;
    h.slots.hold = false;
    h.slots.waiting.length = 0;
    h.hostBox.width = 800;
    h.hostBox.height = 480;
    h.grid.setSearchResult("sess-a", null);
    h.grid.setSurfaceFailure("sess-a", null);
    __clearRegistryForTests();
    resetTerminalFontSize();
    vi.stubGlobal("ResizeObserver", TestResizeObserver);
    for (const prop of ["clientWidth", "offsetWidth"]) {
      Object.defineProperty(HTMLElement.prototype, prop, {
        configurable: true,
        get: () => h.hostBox.width,
      });
    }
    for (const prop of ["clientHeight", "offsetHeight"]) {
      Object.defineProperty(HTMLElement.prototype, prop, {
        configurable: true,
        get: () => h.hostBox.height,
      });
    }
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
      setTimeout(() => cb(0), 0),
    );
    vi.stubGlobal("cancelAnimationFrame", (id: number) => clearTimeout(id));
  });

  afterEach(() => {
    cleanup();
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  function renderPane(
    props: {
      kind?: "codex" | "claude-code" | "shell";
      sessionId?: string;
      recoverableAfterReboot?: boolean;
      onSpawned?: (id: string) => void;
      active?: boolean;
      /** Layout ids. The tab is there until the test closes it
       *  (`h.state.closedTabs`). */
      cellId?: string;
      tabId?: string;
    } = {},
  ) {
    const [visible, setVisible] = createSignal(true);
    // Whether the grid shows the pane: false unmounts it, as closing its tab
    // or the grid dropping it does.
    const [mounted, setMounted] = createSignal(true);
    const result = render(() => (
      <Show when={mounted()}>
        <TerminalPane
          surfaceKey="a"
          sessionId={"sessionId" in props ? props.sessionId : "sess-a"}
          kind={props.kind ?? "codex"}
          cellId={props.cellId}
          tabId={props.tabId}
          recoverableAfterReboot={props.recoverableAfterReboot}
          onSpawned={props.onSpawned}
          visible={visible()}
          active={props.active ?? true}
        />
      </Show>
    ));
    const pane = (): HTMLElement => result.getByTestId("terminal-pane");
    return { ...result, pane, setVisible, setMounted };
  }

  it("reattaches once at the size its box holds, with no output channel", async () => {
    const { pane } = renderPane();
    await settle();

    // No terminal DOM: the pane's body is its empty terminal place.
    expect(pane().firstElementChild?.hasAttribute("data-terminal-host")).toBe(true);
    expect(pane().firstElementChild?.childElementCount).toBe(0);
    const reattaches = calls("terminal_reattach");
    expect(reattaches.length).toBe(1);
    expect(attachCalls()).toBe(1);
    expect(attachSize(reattaches[0])).toEqual(estimatedSize());
    // The output goes to the native terminal: nothing to stream to the web.
    expect(reattaches[0]).not.toHaveProperty("onData");
    // Lifecycle bookkeeping still runs: the harness state is pulled.
    expect(calls("agent_state").length).toBe(1);
  });

  it("never resizes tmux from the web: geometry, show and font zoom", async () => {
    const { setVisible } = renderPane();
    await settle();
    h.invokes.length = 0;

    h.hostBox.width = 1200;
    h.hostBox.height = 640;
    fireResizeObservers();
    await settle();
    setVisible(false);
    await settle();
    setVisible(true);
    await settle();
    nudgeTerminalFontSize(5);
    await settle();

    expect(calls("terminal_resize")).toEqual([]);
    expect(attachCalls()).toBe(0);
  });

  it("spawns a fresh harness at the size its box holds and reports the session", async () => {
    const onSpawned = vi.fn();
    renderPane({ sessionId: undefined, onSpawned });
    await settle();

    const spawns = calls("terminal_spawn");
    expect(spawns.length).toBe(1);
    expect(attachSize(spawns[0])).toEqual(estimatedSize());
    expect(spawns[0]).not.toHaveProperty("onData");
    expect(onSpawned).toHaveBeenCalledWith("sess-new");
    expect(calls("terminal_resize")).toEqual([]);
  });

  it("sends the size its box holds per attach, the last one while hidden, none before it had one", async () => {
    h.hostBox.width = 0;
    h.hostBox.height = 0;
    const { getByText } = renderPane({ kind: "claude-code" });
    await settle();
    // Never laid out: no size at all, so tmux keeps the one it has.
    const first = calls("terminal_reattach")[0].args as Record<string, unknown>;
    expect(Object.keys(first)).not.toContain("cols");
    expect(Object.keys(first)).not.toContain("rows");

    h.hostBox.width = 1200;
    h.hostBox.height = 640;
    emit("terminal:process-exited", { sessionId: "sess-a", exitCode: 0 });
    await settle();
    fireEvent.click(getByText("Recover"));
    await settle();
    expect(attachSize(calls("terminal_respawn_dead")[0])).toEqual(
      calculateTerminalDimensions(1200, 640, 13),
    );

    // No box now (hidden): the size it measured last.
    h.hostBox.width = 0;
    h.hostBox.height = 0;
    emit("terminal:process-exited", { sessionId: "sess-a", exitCode: 0 });
    await settle();
    fireEvent.click(getByText("Recover"));
    await settle();
    expect(attachSize(calls("terminal_respawn_dead")[1])).toEqual(
      calculateTerminalDimensions(1200, 640, 13),
    );
  });

  it("registers in the terminal registry like any pane, and leaves it on unmount", async () => {
    const [mounted, setMounted] = createSignal(true);
    const { queryByText } = render(() => (
      <Show when={mounted()}>
        <TerminalPane
          surfaceKey="a"
          sessionId="sess-a"
          kind="codex"
          projectSlug="proj"
          worktreeId="wt"
          visible
          active
        />
      </Show>
    ));
    await settle();

    const entries = listTerminals();
    expect(entries.length).toBe(1);
    expect(entries[0]).toEqual({
      paneId: "a",
      sessionId: "sess-a",
      kind: "codex",
      projectSlug: "proj",
      worktreeId: "wt",
    });
    expect(queryByText("History")).toBeNull();

    setMounted(false);
    await settle();
    expect(listTerminals()).toEqual([]);
  });

  it("re-registers under the new session id when a self-heal rotates it", async () => {
    h.selfHealSessionId = "sess-healed";
    const { pane } = renderPane({ kind: "claude-code" });
    await settle();
    expect(listTerminals().map((e) => e.sessionId)).toEqual(["sess-a"]);

    window.dispatchEvent(
      new CustomEvent("raum:terminal-self-heal", { detail: { sessionId: "sess-a" } }),
    );
    await settle();

    expect(calls("terminal_self_heal").length).toBe(1);
    expect(pane().dataset.sessionId).toBe("sess-healed");
    expect(listTerminals().map((e) => [e.paneId, e.sessionId])).toEqual([["a", "sess-healed"]]);
  });

  it("zooms the font one step for a native chord replayed to the focused pane", async () => {
    const [activeKey, setActiveKey] = createSignal<string | null>("b");
    render(() => (
      <>
        <TerminalPane
          surfaceKey="a"
          sessionId="sess-a"
          kind="codex"
          visible
          active={activeKey() === "a"}
        />
        <TerminalPane
          surfaceKey="b"
          sessionId="sess-b"
          kind="claude-code"
          visible
          active={activeKey() === "b"}
        />
        <TerminalPane
          surfaceKey="c"
          sessionId="sess-c"
          kind="opencode"
          visible
          active={activeKey() === "c"}
        />
      </>
    ));
    await settle();
    // What `replayNativeKey` dispatches for Cmd+= / Cmd+- / Cmd+0.
    const replay = (key: string): void => {
      window.dispatchEvent(
        new KeyboardEvent("keydown", { key, metaKey: true, bubbles: true, cancelable: true }),
      );
    };

    replay("=");
    expect(terminalFontSize()).toBe(14);
    replay("+");
    expect(terminalFontSize()).toBe(15);
    replay("-");
    expect(terminalFontSize()).toBe(14);
    replay("0");
    expect(terminalFontSize()).toBe(13);

    // A key typed into a web field belongs to that field.
    const field = document.createElement("input");
    document.body.appendChild(field);
    field.dispatchEvent(
      new KeyboardEvent("keydown", { key: "=", metaKey: true, bubbles: true, cancelable: true }),
    );
    expect(terminalFontSize()).toBe(13);
    field.remove();

    // No pane focused: nobody answers.
    setActiveKey(null);
    await settle();
    replay("=");
    expect(terminalFontSize()).toBe(13);
    expect(calls("terminal_resize")).toEqual([]);
  });

  it("opens no menu for a right-click that reaches the web", async () => {
    const { pane, queryByText } = renderPane();
    await settle();

    // The empty sheet before the session is drawn: nothing to act on. The
    // native terminal's right-click arrives as a grid event instead.
    fireEvent.contextMenu(pane(), { clientX: 10, clientY: 10 });
    expect(queryByText("Copy All")).toBeNull();
  });

  it("reattaches again when it mounts again", async () => {
    const [mounted, setMounted] = createSignal(true);
    render(() => (
      <Show when={mounted()}>
        <TerminalPane surfaceKey="a" sessionId="sess-a" kind="claude-code" visible active />
      </Show>
    ));
    await settle();
    expect(calls("terminal_reattach").length).toBe(1);

    setMounted(false);
    await settle();
    setMounted(true);
    await settle();

    expect(calls("terminal_reattach").length).toBe(2);
  });

  it("shows the waking cover while a parked session is brought back", async () => {
    let finish: (value: unknown) => void = () => undefined;
    h.state.respawnDead = () => new Promise((resolve) => (finish = resolve));
    const { queryByRole } = renderPane({ kind: "claude-code", recoverableAfterReboot: true });
    await settle();

    const respawns = calls("terminal_respawn_dead");
    expect(respawns.length).toBe(1);
    expect(attachSize(respawns[0])).toEqual(estimatedSize());
    expect(queryByRole("status")?.textContent).toContain("Waking this session");

    finish({ sessionId: "sess-a", historyStatus: "provider-replay" });
    await settle();
    expect(queryByRole("status")).toBeNull();
  });

  it("keeps the pane recoverable when bringing it back fails", async () => {
    h.state.respawnDead = () => Promise.reject("not-found");
    const { getByText } = renderPane({ kind: "claude-code", recoverableAfterReboot: true });
    await settle();
    fireResizeObservers();
    await settle();

    expect(calls("terminal_spawn")).toEqual([]);
    expect(getByText("Recover")).toBeTruthy();
    expect(getByText(/Could not bring this session back: not-found/)).toBeTruthy();
  });

  it("keeps the pane on its session when its resume cannot commit now, never spawning afresh", async () => {
    h.state.respawnDead = () =>
      Promise.resolve({ sessionId: "sess-a", historyStatus: "unavailable", message: "stale id" });
    const { getByText } = renderPane({ kind: "claude-code", recoverableAfterReboot: true });
    await settle();
    fireResizeObservers();
    await settle();

    expect(calls("terminal_respawn_dead").length).toBe(1);
    expect(calls("terminal_spawn")).toEqual([]);
    expect(getByText("Recover")).toBeTruthy();
    expect(getByText(/stale id/)).toBeTruthy();
  });

  it("shows the exit overlay and recovers from it", async () => {
    const { getByText } = renderPane({ kind: "claude-code" });
    await settle();

    emit("terminal:process-exited", { sessionId: "sess-a", exitCode: 0 });
    await settle();
    expect(getByText("Exited cleanly")).toBeTruthy();

    fireEvent.click(getByText("Recover"));
    await settle();
    const respawns = calls("terminal_respawn_dead");
    expect(respawns.length).toBe(1);
    expect(attachSize(respawns[0])).toEqual(estimatedSize());
  });

  it("reattaches when the bridge is lost", async () => {
    renderPane();
    await settle();
    expect(calls("terminal_reattach").length).toBe(1);

    emit("terminal:bridge-lost", { sessionId: "sess-a", exitCode: null });
    await settle();

    expect(calls("terminal_reattach").length).toBe(2);
  });

  // ---- attach slots and bridge recovery -------------------------------------------

  /** Grant the slots held back, and stop holding them. */
  function releaseSlots(): void {
    h.slots.hold = false;
    for (const grant of h.slots.waiting.splice(0)) grant();
  }

  it("runs every attach in an attach slot, and gives each slot back", async () => {
    const { getByText } = renderPane({ kind: "claude-code", active: false });
    await settle();
    emit("terminal:bridge-lost", { sessionId: "sess-a", exitCode: null });
    await settle();
    emit("terminal:process-exited", { sessionId: "sess-a", exitCode: 0 });
    await settle();
    fireEvent.click(getByText("Recover"));
    await settle();
    window.dispatchEvent(
      new CustomEvent("raum:terminal-self-heal", { detail: { sessionId: "sess-a" } }),
    );
    await settle();

    // Reattach, bridge recovery, Recover, self-heal: a slot each, at the
    // priority of a shown pane that is not the focused one.
    expect(attachCalls()).toBe(4);
    expect(h.slots.asked).toEqual([1, 1, 1, 1]);
    expect(h.slots.held).toBe(0);
  });

  it("waits for an attach slot before recovering a lost bridge", async () => {
    renderPane();
    await settle();
    h.slots.hold = true;

    emit("terminal:bridge-lost", { sessionId: "sess-a", exitCode: null });
    await settle();
    expect(calls("terminal_reattach").length).toBe(1);

    releaseSlots();
    await settle();
    expect(calls("terminal_reattach").length).toBe(2);
    expect(h.slots.held).toBe(0);
  });

  it("recovers a bridge lost while hidden only once it is shown", async () => {
    const { setVisible } = renderPane();
    await settle();
    setVisible(false);
    await settle(0);

    emit("terminal:bridge-lost", { sessionId: "sess-a", exitCode: null });
    await settle(3000);
    expect(calls("terminal_reattach").length).toBe(1);

    setVisible(true);
    await settle();
    expect(calls("terminal_reattach").length).toBe(2);
    expect(attachSize(calls("terminal_reattach")[1])).toEqual(estimatedSize());
  });

  it("says a lost connection after three failed recoveries, and reconnects from it", async () => {
    const { getByText, queryByText } = renderPane();
    await settle();
    h.state.reattach = () => Promise.reject("not-found");

    emit("terminal:bridge-lost", { sessionId: "sess-a", exitCode: null });
    await settle(3000);
    // Three tries, no fresh spawn: the harness may still run in tmux.
    expect(calls("terminal_reattach").length).toBe(4);
    expect(calls("terminal_spawn")).toEqual([]);
    expect(getByText("Connection lost")).toBeTruthy();

    h.state.reattach = null;
    fireEvent.click(getByText("Reconnect"));
    await settle();
    expect(calls("terminal_reattach").length).toBe(5);
    expect(queryByText("Connection lost")).toBeNull();
  });

  it("retries a reattach another one holds up for 8 s, then says it is busy", async () => {
    h.state.reattach = () => Promise.reject("reattach-in-flight");
    const { getByText } = renderPane();
    await settle(7_000);
    expect(() => getByText(/Reattach is still busy/)).toThrow();

    await settle(2_000);
    expect(calls("terminal_reattach").length).toBe(33);
    expect(getByText(/Reattach is still busy/)).toBeTruthy();
    expect(calls("terminal_spawn")).toEqual([]);
    expect(h.slots.held).toBe(0);
  });

  it("starts no second reattach from a box change while a held-up one waits to retry", async () => {
    let refusals = 1;
    h.state.reattach = () => {
      if (refusals-- > 0) return Promise.reject("reattach-in-flight");
      return Promise.resolve({ sessionId: "sess-a", historyStatus: "live-bridge" });
    };
    renderPane();
    await settle(160);
    expect(calls("terminal_reattach").length).toBe(1);

    // The box changes inside the retry window.
    h.hostBox.width = 900;
    fireResizeObservers();
    await settle(1_000);

    expect(calls("terminal_reattach").length).toBe(2);
    expect(calls("terminal_spawn")).toEqual([]);
  });

  it("never spawns over its own session while a bridge recovery is held up", async () => {
    const onSpawned = vi.fn();
    const { getByText } = renderPane({ sessionId: undefined, onSpawned });
    await settle();
    expect(calls("terminal_spawn").length).toBe(1);
    expect(onSpawned).toHaveBeenCalledWith("sess-new");

    h.state.reattach = () => Promise.reject("reattach-in-flight");
    emit("terminal:bridge-lost", { sessionId: "sess-new", exitCode: null });
    await settle(100);
    // A box change and a show while the recovery waits to retry.
    h.hostBox.width = 900;
    fireResizeObservers();
    await settle(9_000);
    h.hostBox.width = 1000;
    fireResizeObservers();
    await settle();

    expect(calls("terminal_spawn").length).toBe(1);
    expect(onSpawned).toHaveBeenCalledTimes(1);
    // Given up for now: the Reconnect button tries again.
    expect(getByText("Connection lost")).toBeTruthy();
    h.state.reattach = null;
    fireEvent.click(getByText("Reconnect"));
    await settle();
    expect(calls("terminal_reattach").at(-1)?.args).toMatchObject({ session_id: "sess-new" });
    expect(calls("terminal_spawn").length).toBe(1);
  });

  it("leaves the stores alone when its tab closed while the reattach ran", async () => {
    let finish: (value: unknown) => void = () => undefined;
    h.state.reattach = () => new Promise((resolve) => (finish = resolve));
    const onSpawned = vi.fn();
    const { setMounted } = renderPane({
      kind: "claude-code",
      onSpawned,
      cellId: "cell-1",
      tabId: "tab-1",
    });
    await settle();
    expect(calls("terminal_reattach").length).toBe(1);

    h.state.closedTabs.add("cell-1/tab-1");
    setMounted(false);
    await settle(0);
    finish({ sessionId: "sess-a", historyStatus: "live-bridge" });
    await settle();

    // No agent state pulled back for the closed session, nothing handed on.
    expect(calls("agent_state")).toEqual([]);
    expect(onSpawned).not.toHaveBeenCalled();
  });

  // ---- tmux not answering in time (contract 9) -------------------------------------

  const timedOut = (sessionId = "sess-a") =>
    Promise.resolve({
      sessionId,
      historyStatus: "tmux-timeout",
      message: "list-sessions: timed out",
    });

  it("says tmux is not responding when a shell's reattach timed out, and retries on request", async () => {
    h.state.reattach = () => timedOut();
    const { getByText, queryByText, queryByTestId } = renderPane({ kind: "shell" });
    await settle();

    expect(queryByTestId("tmux-stalled")?.textContent).toContain("tmux is not responding");
    // Nothing reads as an exit, and nothing can kill the shell or replace it.
    expect(queryByText(/Exited|exit code/)).toBeNull();
    expect(queryByText("Relaunch")).toBeNull();
    fireResizeObservers();
    await settle(3000);
    expect(calls("terminal_spawn")).toEqual([]);
    expect(calls("terminal_kill")).toEqual([]);
    expect(calls("terminal_reattach").length).toBe(1);

    h.state.reattach = null;
    fireEvent.click(getByText("Retry"));
    await settle();
    expect(calls("terminal_reattach").length).toBe(2);
    expect(queryByTestId("tmux-stalled")).toBeNull();
    expect(calls("terminal_spawn")).toEqual([]);
  });

  it("does not spawn again by itself after a spawn tmux did not answer", async () => {
    h.state.spawn = () => Promise.reject("tmux-timeout: new-session did not answer in 5s");
    const onSpawned = vi.fn();
    const { getByText, queryByTestId } = renderPane({ sessionId: undefined, onSpawned });
    await settle();
    expect(calls("terminal_spawn").length).toBe(1);
    // The session may exist after all: the dock would show it.
    expect(queryByTestId("tmux-stalled")?.textContent).toContain("shows in the dock");

    // A box change used to retry a failed spawn: not this one.
    h.hostBox.width = 1000;
    fireResizeObservers();
    await settle(3000);
    expect(calls("terminal_spawn").length).toBe(1);

    h.state.spawn = null;
    fireEvent.click(getByText("Retry"));
    await settle();
    expect(calls("terminal_spawn").length).toBe(2);
    expect(onSpawned).toHaveBeenCalledWith("sess-new");
    expect(queryByTestId("tmux-stalled")).toBeNull();
  });

  it("shows the stall for a Recover or a self-heal tmux did not answer", async () => {
    const { getByText, queryByTestId, queryByText } = renderPane({ kind: "claude-code" });
    await settle();
    emit("terminal:process-exited", { sessionId: "sess-a", exitCode: 0 });
    await settle();

    h.state.respawnDead = () => timedOut();
    fireEvent.click(getByText("Recover"));
    await settle();
    expect(queryByTestId("tmux-stalled")).not.toBeNull();
    expect(queryByText("Exited cleanly")).toBeNull();
    // Retry repeats the Recover.
    h.state.respawnDead = null;
    fireEvent.click(getByText("Retry"));
    await settle();
    expect(calls("terminal_respawn_dead").length).toBe(2);
    expect(queryByTestId("tmux-stalled")).toBeNull();

    h.state.selfHeal = () => timedOut();
    window.dispatchEvent(
      new CustomEvent("raum:terminal-self-heal", { detail: { sessionId: "sess-a" } }),
    );
    await settle();
    expect(queryByTestId("tmux-stalled")).not.toBeNull();
    expect(calls("terminal_kill")).toEqual([]);
  });

  // ---- a session being closed (contract 9 (d)) ----------------------------------

  /** What the pane shows besides its body: the error bar, the waking cover,
   *  the reconnect badge, the lost banner, the exit overlay. */
  function overlaysShown(queryByText: (text: string | RegExp) => HTMLElement | null): string[] {
    return [/closed/, /Waking this session/, /Reconnecting/, "Connection lost", "Recover"].flatMap(
      (text) => (queryByText(text) ? [String(text)] : []),
    );
  }

  it("does nothing more for a session being closed: no spawn in its place, no error", async () => {
    h.state.reattach = () => Promise.reject("closed");
    const onSpawned = vi.fn();
    const { pane, queryByText, setVisible } = renderPane({
      onSpawned,
      cellId: "cell-1",
      tabId: "tab-1",
    });
    await settle();
    // A later show or box change does not try again either.
    setVisible(false);
    await settle(0);
    setVisible(true);
    fireResizeObservers();
    await settle(3000);

    expect(calls("terminal_reattach").length).toBe(1);
    expect(calls("terminal_spawn")).toEqual([]);
    expect(calls("native_grid_replay_snapshot")).toEqual([]);
    expect(calls("terminal_kill")).toEqual([]);
    expect(onSpawned).not.toHaveBeenCalled();
    expect(pane().dataset.sessionId).toBe("sess-a");
    expect(overlaysShown(queryByText)).toEqual([]);
  });

  it("stops recovering a lost bridge once its session is being closed", async () => {
    const { queryByText } = renderPane();
    await settle();
    h.state.reattach = () => Promise.reject("closed");

    emit("terminal:bridge-lost", { sessionId: "sess-a", exitCode: null });
    await settle(3000);

    expect(calls("terminal_reattach").length).toBe(2);
    expect(calls("terminal_spawn")).toEqual([]);
    expect(overlaysShown(queryByText)).toEqual([]);
  });

  it("brings back no session being closed after a reboot, and offers no Recover", async () => {
    h.state.respawnDead = () => Promise.reject("closed");
    const { queryByText } = renderPane({ kind: "claude-code", recoverableAfterReboot: true });
    await settle();
    fireResizeObservers();
    await settle();

    expect(calls("terminal_respawn_dead").length).toBe(1);
    expect(calls("terminal_spawn")).toEqual([]);
    expect(overlaysShown(queryByText)).toEqual([]);
  });

  it("reports nothing when Recover or a self-heal meets a session being closed", async () => {
    const { getByText, queryByText } = renderPane({ kind: "claude-code" });
    await settle();
    emit("terminal:process-exited", { sessionId: "sess-a", exitCode: 0 });
    await settle();

    h.state.respawnDead = () => Promise.reject("closed");
    fireEvent.click(getByText("Recover"));
    await settle();
    expect(calls("terminal_respawn_dead").length).toBe(1);
    expect(queryByText(/closed/)).toBeNull();

    h.state.selfHeal = () => Promise.reject("closed");
    window.dispatchEvent(
      new CustomEvent("raum:terminal-self-heal", { detail: { sessionId: "sess-a" } }),
    );
    await settle();
    expect(calls("terminal_self_heal").length).toBe(1);
    expect(overlaysShown(queryByText)).toEqual([]);
    expect(calls("terminal_spawn")).toEqual([]);
  });

  it("says so while the grid cannot build its terminal, until it is built", async () => {
    const { queryByTestId } = renderPane();
    await settle();
    expect(queryByTestId("terminal-surface-failure")).toBeNull();

    h.grid.setSurfaceFailure("sess-a", { reason: "unknown" });
    await settle(0);
    expect(queryByTestId("terminal-surface-failure")?.textContent).toBe(
      "Could not create the terminal — retrying",
    );
    // The same attempt again, its cause known now.
    h.grid.setSurfaceFailure("sess-a", { reason: "out-of-memory" });
    await settle(0);
    expect(queryByTestId("terminal-surface-failure")?.textContent).toBe(
      "Could not create the terminal (out of memory) — retrying",
    );
    // No display awake: it fills in once one wakes.
    h.grid.setSurfaceFailure("sess-a", { reason: "display-asleep" });
    await settle(0);
    expect(queryByTestId("terminal-surface-failure")?.textContent).toBe(
      "Waiting for the display to wake…",
    );

    h.grid.setSurfaceFailure("sess-a", null);
    await settle(0);
    expect(queryByTestId("terminal-surface-failure")).toBeNull();
    // Nothing of it reaches the backend: the grid retries by itself.
    expect(attachCalls()).toBe(1);
  });

  // ---- shells -------------------------------------------------------------------

  it("reattaches a shell at the size its box holds, with no harness state to pull", async () => {
    renderPane({ kind: "shell" });
    await settle();

    const reattaches = calls("terminal_reattach");
    expect(reattaches.length).toBe(1);
    expect(attachSize(reattaches[0])).toEqual(estimatedSize());
    expect(calls("agent_state")).toEqual([]);
    expect(listTerminals().map((e) => [e.sessionId, e.kind])).toEqual([["sess-a", "shell"]]);

    // Nothing more once the box changes or time passes.
    h.hostBox.width = 1200;
    fireResizeObservers();
    await settle(3000);
    expect(attachCalls()).toBe(1);
    expect(calls("terminal_capture_text")).toEqual([]);
  });

  it("relaunches an exited shell in place", async () => {
    const onSpawned = vi.fn();
    const { getByText, queryByText } = renderPane({ kind: "shell", onSpawned });
    await settle();

    emit("terminal:process-exited", { sessionId: "sess-a", exitCode: 1 });
    await settle();
    expect(getByText("Crashed (exit 1)")).toBeTruthy();

    fireEvent.click(getByText("Relaunch"));
    await settle();

    expect(calls("terminal_kill")).toEqual([{ sessionId: "sess-a" }]);
    const spawns = calls("terminal_spawn");
    expect(spawns.length).toBe(1);
    expect(attachSize(spawns[0])).toEqual(estimatedSize());
    expect((spawns[0].args as { kind: string }).kind).toBe("shell");
    expect(onSpawned).toHaveBeenCalledWith("sess-new");
    expect(queryByText("Relaunch")).toBeNull();
    // A relaunch starts clean: nothing of the dead shell is carried over.
    expect(calls("native_grid_replay_snapshot")).toEqual([]);
  });

  // ---- after a reboot: a new session continues the old one's history ----------

  it("continues a shell whose session is gone from its stored history", async () => {
    h.state.reattach = () => Promise.reject("not-found");
    let finishReplay: (value: unknown) => void = () => undefined;
    h.state.replay = () => new Promise((resolve) => (finishReplay = resolve));
    const onSpawned = vi.fn();
    const { pane } = renderPane({ kind: "shell", onSpawned, cellId: "cell-1", tabId: "tab-1" });
    await settle();

    const spawns = calls("terminal_spawn");
    expect(spawns.length).toBe(1);
    expect(attachSize(spawns[0])).toEqual(estimatedSize());
    expect(calls("native_grid_replay_snapshot")).toEqual([
      { sessionId: "sess-new", fromSessionId: "sess-a" },
    ]);
    const order = h.invokes.map((c) => c.cmd);
    expect(order.indexOf("terminal_spawn")).toBeLessThan(
      order.indexOf("native_grid_replay_snapshot"),
    );
    // Nothing names the new session (so no grid snapshot routes it) before
    // the backend has the replay for its first seed.
    expect(onSpawned).not.toHaveBeenCalled();
    expect(pane().dataset.sessionId).toBe("");

    finishReplay(true);
    await settle();
    expect(onSpawned).toHaveBeenCalledWith("sess-new");
    expect(pane().dataset.sessionId).toBe("sess-new");
    // Its tab is still there: nothing is killed.
    expect(calls("terminal_kill")).toEqual([]);
  });

  it("kills the new session when its tab closes during the replay, and never reports it", async () => {
    h.state.reattach = () => Promise.reject("not-found");
    let finishReplay: (value: unknown) => void = () => undefined;
    h.state.replay = () => new Promise((resolve) => (finishReplay = resolve));
    const onSpawned = vi.fn();
    const { setMounted } = renderPane({
      kind: "shell",
      onSpawned,
      cellId: "cell-1",
      tabId: "tab-1",
    });
    await settle();
    expect(calls("native_grid_replay_snapshot")).toEqual([
      { sessionId: "sess-new", fromSessionId: "sess-a" },
    ]);

    // The user closes the tab while the replay is pending: the layout drops
    // it and the grid its pane. The close kills what the tab held, the old
    // session; nothing has named the new one yet.
    h.state.closedTabs.add("cell-1/tab-1");
    setMounted(false);
    await settle(0);
    finishReplay(true);
    await settle();

    expect(calls("terminal_kill")).toEqual([{ sessionId: "sess-new" }]);
    expect(onSpawned).not.toHaveBeenCalled();
  });

  it("still hands the new session to a tab that outlives its pane during the replay", async () => {
    // The grid can drop a pane whose tab lives on (a split undone before its
    // spawn returned); `setTabSessionId` docks that tab, so the session must
    // reach it rather than be killed.
    h.state.reattach = () => Promise.reject("not-found");
    let finishReplay: (value: unknown) => void = () => undefined;
    h.state.replay = () => new Promise((resolve) => (finishReplay = resolve));
    const onSpawned = vi.fn();
    const { setMounted } = renderPane({
      kind: "shell",
      onSpawned,
      cellId: "cell-1",
      tabId: "tab-1",
    });
    await settle();

    setMounted(false);
    await settle(0);
    finishReplay(true);
    await settle();

    expect(onSpawned).toHaveBeenCalledWith("sess-new");
    expect(calls("terminal_kill")).toEqual([]);
  });

  it("kills a fresh spawn that resolves after its tab closed, and never reports it", async () => {
    let finishSpawn: (value: unknown) => void = () => undefined;
    h.state.spawn = () => new Promise((resolve) => (finishSpawn = resolve));
    const onSpawned = vi.fn();
    const { setMounted } = renderPane({
      sessionId: undefined,
      onSpawned,
      cellId: "cell-1",
      tabId: "tab-1",
    });
    await settle();
    expect(calls("terminal_spawn").length).toBe(1);

    h.state.closedTabs.add("cell-1/tab-1");
    setMounted(false);
    await settle(0);
    finishSpawn("sess-new");
    await settle();

    expect(calls("terminal_kill")).toEqual([{ sessionId: "sess-new" }]);
    expect(onSpawned).not.toHaveBeenCalled();
    // A fresh spawn has nothing to continue.
    expect(calls("native_grid_replay_snapshot")).toEqual([]);
  });

  it("takes the new session even when the replay fails", async () => {
    h.state.reattach = () => Promise.reject("not-found");
    h.state.replay = () => Promise.reject("invalid: unreadable");
    const onSpawned = vi.fn();
    const { pane } = renderPane({ kind: "shell", onSpawned });
    await settle();

    expect(calls("native_grid_replay_snapshot").length).toBe(1);
    expect(onSpawned).toHaveBeenCalledWith("sess-new");
    expect(pane().dataset.sessionId).toBe("sess-new");
    expect(calls("terminal_spawn").length).toBe(1);
  });

  // ---- find (contract 7) --------------------------------------------------------

  /** What the dock's `global-search` handler dispatches for ⌘F in a pane,
   *  including a chord a native terminal handed back (`isReplayedNativeKey`). */
  function requestFind(): void {
    window.dispatchEvent(new CustomEvent("raum:pane-find-requested"));
  }

  /** `native_grid_perform` actions, in order. */
  function performed(): unknown[] {
    return calls("native_grid_perform").map((args) => args.action);
  }

  it("opens the find box on a find request and drives the native search", async () => {
    const { getByTestId, queryByTestId, queryByLabelText } = renderPane();
    await settle();
    h.invokes.length = 0;

    requestFind();
    await settle();
    const box = getByTestId("pane-find-overlay");
    // The native search has no case option: no toggle that would do nothing.
    expect(queryByLabelText("Match case")).toBeNull();
    // The webview takes the keyboard so typing reaches the box.
    expect(performed()).toEqual(["blur"]);

    const input = box.querySelector("input") as HTMLInputElement;
    fireEvent.input(input, { target: { value: "needle" } });
    await settle(200);
    expect(calls("native_grid_search")).toEqual([
      { sessionId: "sess-a", query: "needle", direction: 0 },
    ]);
    h.grid.setSearchResult("sess-a", { total: 5, index: 1 });
    await settle(0);
    expect(box.textContent).toContain("2/5");

    fireEvent.keyDown(input, { key: "Enter" });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(calls("native_grid_search").map((args) => args.direction)).toEqual([0, 1, -1]);

    // Closing clears the search and gives the native terminal the keyboard.
    fireEvent.keyDown(input, { key: "Escape" });
    await settle();
    expect(queryByTestId("pane-find-overlay")).toBeNull();
    expect(calls("native_grid_search").at(-1)).toEqual({
      sessionId: "sess-a",
      query: "",
      direction: 0,
    });
    expect(performed()).toEqual(["blur", "focus"]);
  });

  it("leaves a find request to the focused pane", async () => {
    const { queryByTestId } = renderPane({ active: false });
    await settle();

    requestFind();
    await settle();
    expect(queryByTestId("pane-find-overlay")).toBeNull();
    expect(calls("native_grid_perform")).toEqual([]);
  });

  // ---- the in-pane menu (contract 7) --------------------------------------------

  /** A right-click on a native body, as `nativeGrid.ts` routes it. */
  function rightClick(detail: Record<string, unknown> = {}): void {
    window.dispatchEvent(
      new CustomEvent("raum:native-pane-context-menu", {
        detail: {
          paneId: "cell-1",
          tabId: "tab-1",
          sessionId: "sess-a",
          x: 40,
          y: 50,
          hasSelection: false,
          link: null,
          ...detail,
        },
      }),
    );
  }

  it("opens its menu for a right-click on its native body and runs it natively", async () => {
    const { getByText, queryByText } = renderPane();
    await settle();

    rightClick();
    await settle(0);
    const menu = getByText("Select All").parentElement as HTMLElement;
    expect([menu.style.left, menu.style.top]).toEqual(["40px", "50px"]);
    // Every item does something on the native terminal.
    expect(Array.from(menu.querySelectorAll("button"), (b) => b.textContent?.trim())).toEqual([
      "Copy",
      "Paste",
      "Copy All",
      "Copy Session Reference",
      "Select All",
      "Scroll to Top",
      "Find…",
      "Clear",
      "Open in Terminal App",
    ]);
    // Copy needs a selection, and there is none; no link was under the pointer.
    expect((getByText("Copy") as HTMLButtonElement).disabled).toBe(true);
    expect(queryByText("Open Link")).toBeNull();

    const actions: Array<[string, string]> = [
      ["Select All", "select-all"],
      ["Paste", "paste"],
      ["Clear", "clear"],
      ["Scroll to Top", "scroll-to-top"],
    ];
    for (const [label, action] of actions) {
      h.invokes.length = 0;
      rightClick();
      await settle(0);
      fireEvent.click(getByText(label));
      await settle(0);
      // The action, then the keyboard back to the terminal; the menu closes.
      expect(performed()).toEqual([action, "focus"]);
      expect(queryByText("Select All")).toBeNull();
    }
  });

  it("copies the native selection and opens the link under the pointer", async () => {
    const { getByText } = renderPane();
    await settle();
    h.invokes.length = 0;

    rightClick({ hasSelection: true, link: "https://example.com/x" });
    await settle(0);
    const copy = getByText("Copy") as HTMLButtonElement;
    expect(copy.disabled).toBe(false);
    fireEvent.click(copy);
    await settle(0);
    expect(performed()).toEqual(["copy", "focus"]);
    expect(getByText("Copied").parentElement?.getAttribute("aria-hidden")).toBe("false");

    rightClick({ link: "https://example.com/x" });
    await settle(0);
    fireEvent.click(getByText("Open Link"));
    expect(openUrl).toHaveBeenCalledWith("https://example.com/x");
  });

  /**
   * The clipboard as WebKit enforces it: a write is allowed only while the
   * click that caused it is still being handled, so one started after an
   * `await` is refused with `NotAllowedError`. A `ClipboardItem` started
   * inside the click may still be waiting for its text.
   */
  function webkitClipboard() {
    let inClick = false;
    const written: string[] = [];
    const refuse = (): never => {
      throw new DOMException("The request is not allowed by the user agent", "NotAllowedError");
    };
    class FakeClipboardItem {
      constructor(readonly items: Record<string, Promise<Blob>>) {}
    }
    const write = vi.fn(async (items: FakeClipboardItem[]) => {
      if (!inClick) refuse();
      written.push(await (await items[0].items["text/plain"]).text());
    });
    const writeText = vi.fn(async (text: string) => {
      if (!inClick) refuse();
      written.push(text);
    });
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { write, writeText },
    });
    const click = (el: Element): void => {
      inClick = true;
      try {
        fireEvent.click(el);
      } finally {
        inClick = false;
      }
    };
    return { click, write, writeText, written };
  }

  /** Whether the "Copied" flash shows. */
  function copiedShown(getByText: (text: string) => HTMLElement): boolean {
    return getByText("Copied").parentElement?.getAttribute("aria-hidden") === "false";
  }

  describe("Copy All", () => {
    afterEach(() => {
      Reflect.deleteProperty(navigator, "clipboard");
    });

    it("copies all of the session's text from tmux, writing inside the click", async () => {
      const clipboard = webkitClipboard();
      let answer: (value: unknown) => void = () => undefined;
      h.state.capture = () => new Promise((resolve) => (answer = resolve));
      const { getByText } = renderPane({ kind: "shell" });
      await settle();

      rightClick();
      await settle(0);
      h.invokes.length = 0;
      clipboard.click(getByText("Copy All"));
      expect(calls("terminal_capture_text")).toEqual([{ sessionIds: ["sess-a"] }]);
      // The write started inside the click, before tmux answered.
      expect(clipboard.write).toHaveBeenCalledTimes(1);
      expect(copiedShown(getByText)).toBe(false);

      answer([{ sessionId: "sess-a", normal: "$ ls\nfile\n\n\n", alternate: "vim\n" }]);
      await settle(0);
      expect(clipboard.written).toEqual(["$ ls\nfile\nvim"]);
      expect(clipboard.writeText).not.toHaveBeenCalled();
      expect(copiedShown(getByText)).toBe(true);
      expect(h.toastError).not.toHaveBeenCalled();
      // The menu closed and gave the keyboard back to the terminal.
      expect(performed()).toEqual(["focus"]);
    });

    it("reports a failed capture and claims no copy", async () => {
      const clipboard = webkitClipboard();
      h.state.capture = () => Promise.reject("unavailable: no tmux server");
      const { getByText } = renderPane({ kind: "shell" });
      await settle();

      rightClick();
      await settle(0);
      clipboard.click(getByText("Copy All"));
      await settle(0);

      expect(clipboard.written).toEqual([]);
      expect(copiedShown(getByText)).toBe(false);
      expect(h.toastError).toHaveBeenCalledWith(
        "Could not copy the pane's text",
        expect.objectContaining({ description: "unavailable: no tmux server" }),
      );
    });

    it("reports a refused clipboard write and claims no copy", async () => {
      const clipboard = webkitClipboard();
      clipboard.write.mockRejectedValue(new DOMException("denied", "NotAllowedError"));
      h.state.captureText = [{ sessionId: "sess-a", normal: "$ ls\n", alternate: null }];
      const { getByText } = renderPane({ kind: "shell" });
      await settle();

      rightClick();
      await settle(0);
      clipboard.click(getByText("Copy All"));
      await settle(0);

      expect(copiedShown(getByText)).toBe(false);
      expect(h.toastError).toHaveBeenCalledWith(
        "Could not copy the pane's text",
        expect.objectContaining({
          description: expect.stringContaining("Clipboard write failed"),
        }),
      );
    });

    it("leaves the clipboard alone for a pane with no text", async () => {
      const clipboard = webkitClipboard();
      h.state.captureText = [{ sessionId: "sess-a", normal: "\n\n", alternate: null }];
      const { getByText } = renderPane({ kind: "shell" });
      await settle();

      rightClick();
      await settle(0);
      clipboard.click(getByText("Copy All"));
      await settle(0);

      expect(clipboard.written).toEqual([]);
      expect(copiedShown(getByText)).toBe(false);
      expect(h.toastError).not.toHaveBeenCalled();
    });
  });

  it("opens find and the terminal app from the menu", async () => {
    const { getByText, getByTestId } = renderPane();
    await settle();
    h.invokes.length = 0;

    rightClick();
    await settle(0);
    fireEvent.click(getByText("Find…"));
    await settle();
    expect(getByTestId("pane-find-overlay")).toBeTruthy();
    // Find keeps the keyboard in the webview.
    expect(performed()).toEqual(["blur"]);

    rightClick();
    await settle(0);
    fireEvent.click(getByText("Open in Terminal App"));
    await settle(0);
    expect(calls("terminal_open_external")).toEqual([{ sessionId: "sess-a" }]);
  });

  it("answers only a right-click on its own session's body", async () => {
    const { queryByText } = renderPane({ cellId: "cell-1", tabId: "tab-1" });
    await settle();

    rightClick({ sessionId: "sess-b" });
    rightClick({ sessionId: null, paneId: "cell-2" });
    rightClick({ sessionId: null, tabId: "tab-2" });
    await settle(0);
    expect(queryByText("Select All")).toBeNull();

    // A tab without a session is matched by its layout pane and tab.
    rightClick({ sessionId: null });
    await settle(0);
    expect(queryByText("Select All")).not.toBeNull();
  });

  it("closes the menu from its backdrop, which the native grid lets clicks through to", async () => {
    const { getByTestId, queryByText } = renderPane();
    await settle();

    rightClick();
    await settle(0);
    const backdrop = getByTestId("pane-context-backdrop");
    // Painted, barely: the overlay scan reports it, so the grid passes the
    // clicks over it to the webview instead of to the terminal.
    expect(backdrop.style.backgroundColor).toBe("rgba(0, 0, 0, 0.02)");
    h.invokes.length = 0;
    fireEvent.mouseDown(backdrop);
    expect(queryByText("Select All")).toBeNull();
    // That click landed in the webview, which took the keyboard from the
    // native terminal: closing gives it back, as choosing an item does.
    expect(performed()).toEqual(["focus"]);

    // A right-click on the backdrop closes it the same way.
    rightClick();
    await settle(0);
    h.invokes.length = 0;
    fireEvent.contextMenu(getByTestId("pane-context-backdrop"));
    expect(queryByText("Select All")).toBeNull();
    expect(performed()).toEqual(["focus"]);
  });

  it("keeps one menu open at a time: its own or the tab menu", async () => {
    setRuntimeLayout([
      {
        id: "cell-2",
        kind: "codex",
        x: 0,
        y: 0,
        w: LAYOUT_UNIT,
        h: LAYOUT_UNIT,
        tabs: [{ id: "tab-2", sessionId: "sess-b" }],
        activeTabId: "tab-2",
      },
    ]);
    const tabMenuOn = () =>
      openTabMenu({
        cellId: "cell-2",
        tabId: "tab-2",
        x: 5,
        y: 5,
      });
    try {
      const { queryByText } = renderPane();
      await settle();

      rightClick();
      await settle(0);
      expect(queryByText("Select All")).not.toBeNull();
      h.invokes.length = 0;
      // A right-click on another pane's native tab, outside this menu's
      // backdrop: the tab menu opens and this one closes, leaving the
      // keyboard to the tab menu.
      expect(tabMenuOn()).toBe(true);
      await settle(0);
      expect(queryByText("Select All")).toBeNull();
      expect(performed()).toEqual([]);

      // And the other way round.
      rightClick();
      await settle(0);
      expect(queryByText("Select All")).not.toBeNull();
      expect(tabMenu()).toBeNull();
    } finally {
      __resetTabMenuForTests();
      __resetRuntimeLayoutForTests();
    }
  });
});
