/**
 * The events a terminal pane answers, with one listener per event for all
 * panes. Every tab keeps its `TerminalPane` mounted (parked or not), so
 * listeners of its own would cost every pane of every project a callback per
 * event.
 *
 *   - By session: the backend's `terminal:process-exited` and
 *     `terminal:bridge-lost`, the keymap's self-heal
 *     (`TERMINAL_SELF_HEAL_EVENT`) and a right-click on a native body
 *     (`NATIVE_PANE_CONTEXT_MENU_EVENT`; one on a tab without a session goes
 *     to every pane, which match it by place).
 *   - To the focused pane: `PANE_FIND_REQUESTED_EVENT` and the keys on the
 *     window's capture phase (the font-zoom chords).
 *
 * The listeners exist while at least one pane is attached.
 */
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import { NATIVE_PANE_CONTEXT_MENU_EVENT, type NativePaneContextMenuDetail } from "./nativeGrid";

/** Asks the pane showing a session to rebuild its harness in place
 *  (`reset-harness`). */
export const TERMINAL_SELF_HEAL_EVENT = "raum:terminal-self-heal";
export interface TerminalSelfHealDetail {
  cellId: string;
  tabId: string;
  sessionId: string;
}

/** Asks the focused pane to open its find box (`spotlight-dock.tsx`). */
export const PANE_FIND_REQUESTED_EVENT = "raum:pane-find-requested";

interface PaneEventHandlers {
  /** The pane's layout place, for a right-click on a tab with no session. */
  place(): { cellId?: string; tabId?: string };
  processExited(exitCode: number): void;
  bridgeLost(): void;
  selfHeal(): void;
  contextMenu(detail: NativePaneContextMenuDetail): void;
  findRequested(): void;
  /** A key on the window's capture phase, while the pane is focused. */
  key(event: KeyboardEvent): void;
}

interface PaneEventsHandle {
  /** The session the pane shows now. */
  setSession(sessionId: string | null): void;
  /** Whether the pane is the focused one. */
  setFocused(focused: boolean): void;
  detach(): void;
}

const attached = new Set<PaneEventHandlers>();
const bySession = new Map<string, Set<PaneEventHandlers>>();
let focused: PaneEventHandlers | null = null;

function panesOf(sessionId: unknown): PaneEventHandlers[] {
  return typeof sessionId === "string" ? [...(bySession.get(sessionId) ?? [])] : [];
}

const onSelfHeal = (ev: Event): void => {
  const detail = (ev as CustomEvent<Partial<TerminalSelfHealDetail>>).detail;
  for (const pane of panesOf(detail?.sessionId)) {
    const { cellId, tabId } = pane.place();
    if (cellId && detail?.cellId !== cellId) continue;
    if (tabId && detail?.tabId !== tabId) continue;
    pane.selfHeal();
  }
};
const onContextMenu = (ev: Event): void => {
  const detail = (ev as CustomEvent<NativePaneContextMenuDetail>).detail;
  if (!detail) return;
  const panes = detail.sessionId ? panesOf(detail.sessionId) : [...attached];
  for (const pane of panes) pane.contextMenu(detail);
};
const onFindRequested = (): void => focused?.findRequested();
const onKey = (ev: KeyboardEvent): void => focused?.key(ev);

/** Bumped on every start and stop: a `listen` that resolves after the stop
 *  it belongs to is undone at once. */
let generation = 0;
let unlisteners: UnlistenFn[] = [];

function start(): void {
  const current = ++generation;
  const keep = (unlisten: UnlistenFn): void => {
    if (current === generation) unlisteners.push(unlisten);
    else unlisten();
  };
  void listen<{ sessionId: string; exitCode: number }>("terminal:process-exited", (ev) => {
    for (const pane of panesOf(ev.payload.sessionId)) pane.processExited(ev.payload.exitCode);
  })
    .then(keep)
    .catch(() => {});
  void listen<{ sessionId: string }>("terminal:bridge-lost", (ev) => {
    for (const pane of panesOf(ev.payload.sessionId)) pane.bridgeLost();
  })
    .then(keep)
    .catch(() => {});
  window.addEventListener(TERMINAL_SELF_HEAL_EVENT, onSelfHeal);
  window.addEventListener(NATIVE_PANE_CONTEXT_MENU_EVENT, onContextMenu);
  window.addEventListener(PANE_FIND_REQUESTED_EVENT, onFindRequested);
  window.addEventListener("keydown", onKey, { capture: true });
}

function stop(): void {
  generation += 1;
  for (const unlisten of unlisteners) unlisten();
  unlisteners = [];
  window.removeEventListener(TERMINAL_SELF_HEAL_EVENT, onSelfHeal);
  window.removeEventListener(NATIVE_PANE_CONTEXT_MENU_EVENT, onContextMenu);
  window.removeEventListener(PANE_FIND_REQUESTED_EVENT, onFindRequested);
  window.removeEventListener("keydown", onKey, { capture: true });
}

/** Attach one pane's handlers. */
export function attachPaneEvents(handlers: PaneEventHandlers): PaneEventsHandle {
  if (attached.size === 0) start();
  attached.add(handlers);
  let session: string | null = null;
  const setSession = (next: string | null): void => {
    if (next === session) return;
    if (session) {
      const set = bySession.get(session);
      set?.delete(handlers);
      if (set?.size === 0) bySession.delete(session);
    }
    session = next;
    if (next) {
      const set = bySession.get(next) ?? new Set<PaneEventHandlers>();
      set.add(handlers);
      bySession.set(next, set);
    }
  };
  const setFocused = (on: boolean): void => {
    if (on) focused = handlers;
    else if (focused === handlers) focused = null;
  };
  return {
    setSession,
    setFocused,
    detach: () => {
      if (!attached.delete(handlers)) return;
      setSession(null);
      setFocused(false);
      if (attached.size === 0) stop();
    },
  };
}

// ---- the panes' boxes -------------------------------------------------------

let boxObserver: ResizeObserver | null = null;
const boxCallbacks = new Map<Element, () => void>();

/** Call `onChange` whenever `element`'s box changes, through one
 *  `ResizeObserver` for all panes. Returns the unobserve. */
export function observePaneBox(element: Element, onChange: () => void): () => void {
  if (typeof ResizeObserver === "undefined") return () => {};
  boxObserver ??= new ResizeObserver((entries) => {
    for (const entry of entries) boxCallbacks.get(entry.target)?.();
  });
  boxCallbacks.set(element, onChange);
  boxObserver.observe(element);
  return () => {
    if (!boxCallbacks.delete(element)) return;
    boxObserver?.unobserve(element);
    if (boxCallbacks.size > 0) return;
    boxObserver?.disconnect();
    boxObserver = null;
  };
}
