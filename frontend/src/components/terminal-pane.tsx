/**
 * `<TerminalPane>` — the web side of one terminal tab.
 *
 * The native grid (`lib/nativeGrid.ts`, `native/PLAN.md`) draws every pane's
 * terminal: a Ghostty terminal the backend feeds straight from tmux. None of
 * the session's output reaches the webview, so this component draws no
 * terminal. It is the controller around one:
 *
 *   - the session lifecycle: the rehydrate gate (Contract 2), the bounded
 *     attach slot, spawn, reattach, recovery after a reboot, Recover,
 *     self-heal, a shell's relaunch, bridge-loss recovery and exit handling;
 *   - the web overlays over the native body: the waking cover, the exit and
 *     "connection lost" overlays, the reconnecting badge, errors, the
 *     "Copied" flash;
 *   - what the user does to the terminal from the web (contract 7): the find
 *     box drives its search, the in-pane menu (opened by its right-click)
 *     runs its actions, the font-zoom chords it hands back change the size;
 *   - the registry entry that tells other code the session has a mounted pane.
 *
 * The native terminal owns the grid size. Spawn, reattach and recovery still
 * send one when the pane has measured its box: what the box holds at the
 * current font size, read once per attach (`sizeArgs`). tmux keeps it only
 * until the native terminal reports its own (a new terminal's first size
 * report, or `native_term.rs` putting tmux back to the native size once a
 * rebuilt bridge registers). A pane that never had a box (hidden since
 * launch) sends none, and tmux keeps the size it has.
 *
 * Every attach runs in an attach slot (`attachScheduler.ts`), and a hidden
 * pane recovers a lost bridge only once it is shown: a tmux restart that
 * drops every bridge must not reattach every pane of every project at once.
 */

import {
  Component,
  Show,
  createEffect,
  createSignal,
  createUniqueId,
  on,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { toast } from "solid-sonner";

import type { AgentKind } from "../lib/agentKind";
import { applyAgentStateToTerminal, isHarnessKind, terminalStore } from "../stores/terminalStore";
import { RaumCobweb } from "./icons/raum-cobweb";
import { copySessionReference, writePendingText } from "../lib/sessionReference";
import { type AgentState, seedAcknowledged, updateSessionState } from "../stores/agentStore";
import { isTabAlive, placedSessionIds, type PromptAuthor } from "../stores/runtimeLayoutStore";
import { type AttachPriority, acquireAttachSlot } from "../lib/attachScheduler";
import { markBoot, registerPersistedPane, settlePersistedPane } from "../lib/bootTiming";
import { attachPaneEvents, observePaneBox } from "../lib/paneEvents";
import { awaitSessionReady } from "../lib/rehydrateGate";
import { registerTerminal, unregisterTerminal } from "../lib/terminalRegistry";
import {
  type NativePaneContextMenuDetail,
  type NativeSurfaceFailure,
  type NativeTerminalAction,
  nativeGridPerform,
  nativeGridSearch,
  nativeSearchResult,
  nativeSurfaceFailure,
} from "../lib/nativeGrid";
import {
  calculateTerminalDimensions,
  nudgeTerminalFontSize,
  resetTerminalFontSize,
  terminalFontSize,
} from "../lib/terminalFont";
import { CopyIcon } from "./icons";
import { PaneFindOverlay, type PaneNativeSearch } from "./terminal-grid/pane-find-overlay";
import { SuggestedCommandsCard } from "./terminal-grid/suggested-commands-card";
import {
  type ShellRunRequest,
  ensureSuggestedCommandsListener,
  seedSuggestion,
} from "../lib/suggestedCommands";
import { closeTabMenu, tabMenu } from "./terminal-grid/tab-menu-store";
import { requestTerminalKill } from "./terminal-grid/utils";

export interface TerminalPaneProps {
  /** Stable identity for a persistent surface. Defaults to a component-local id. */
  surfaceKey?: string;
  /** Pre-existing tmux session to re-attach to; omit to spawn a fresh one. */
  sessionId?: string;
  kind: AgentKind;
  cwd?: string;
  projectSlug?: string;
  worktreeId?: string;
  /** Layout cell id owning this surface. Set only for layout-bound surfaces
   *  (orphan surfaces leave it undefined). Used to detect spawns whose owning
   *  tab was removed mid-flight so we can self-destruct the resolved session. */
  cellId?: string;
  /** Layout tab id owning this surface. Pairs with `cellId`. */
  tabId?: string;
  /** A hidden surface stays mounted but never spawns until it is shown. */
  visible?: boolean;
  /** Whether this surface is the active/focused view owner. */
  active?: boolean;
  /** Called once after `terminal_spawn` resolves with the new session id. */
  onSpawned?: (sessionId: string) => void;
  /** Called when the user clicks the exit overlay to dismiss the pane. */
  onRequestClose?: () => void;
  /** Optional initial prompt forwarded into the harness's launch command on
   *  first spawn. Used by the cross-harness review feature; ignored when the
   *  pane is reattaching to an existing session. */
  initialPrompt?: string;
  /** Who wrote `initialPrompt` (`doppel` for a card's launch); forwarded as
   *  `prompt_author`. Absent: raum. */
  promptAuthor?: PromptAuthor;
  /** Optional one-shot model + effort override forwarded to `terminal_spawn`
   *  on first spawn. Used by the cross-harness review picker; ignored on
   *  reattach. */
  modelOverride?: { model: string; effort?: string };
  /** Shell panes only: a managed run to launch with the new pane. */
  initialRun?: ShellRunRequest;
  onSpawnError?: (error: unknown) => void;
  /** When true, the previous tmux server died (typically OS reboot) but the
   *  tracked row carries enough state for the harness's native `--resume` to
   *  rebuild the conversation. The pane auto-fires `terminal_respawn_dead`
   *  on first mount instead of waiting for a manual Recover click. */
  recoverableAfterReboot?: boolean;
}

/** Pull the harness state the backend seeded from `sessions.toml` after
 *  `terminal_reattach` resolves. The reattach path registers the state
 *  machine synchronously, so by the time this invoke fires the machine
 *  exists — no race with the async `listen()` handshake that powers the
 *  live `agent-state-changed` stream. Populates both the agent store and
 *  the terminal store's `workingState` so top-row counters and per-pane
 *  indicators render the correct state on app reload. */
async function hydrateHarnessStateAfterReattach(
  sessionId: string,
  kind: AgentKind,
): Promise<AgentState | null> {
  try {
    // `agent_state` returns the persisted reading: the state plus its true
    // entry timestamp and whether the user already acknowledged it. We seed
    // all three so the reattached pane restores the honest pre-reload picture
    // instead of stamping `Date.now()` (stale "done 4s") and re-flooding the
    // rail with already-seen completions.
    const result = await invoke<{
      state: AgentState;
      entered_at_ms?: number | null;
      acked: boolean;
    } | null>("agent_state", {
      sessionId,
    });
    if (!result) return null;
    updateSessionState(sessionId, kind, result.state, undefined, {
      enteredStateAtMs: result.entered_at_ms ?? undefined,
      seeded: true,
    });
    // Restore the ack for a done-style state the user had already seen; the
    // rail stays quiet across the reload. `waiting` is sticky, never acked.
    if (result.acked && (result.state === "completed" || result.state === "errored")) {
      seedAcknowledged(sessionId);
    }
    applyAgentStateToTerminal(sessionId, result.state);
    return result.state;
  } catch (e) {
    console.warn("[TerminalPane] agent_state hydrate failed", e);
    return null;
  }
}

interface SpawnArgs {
  project_slug?: string;
  worktree_id?: string;
  kind: AgentKind;
  cwd?: string;
  /** The size the pane's box holds, so the harness boots at about its real
   *  size until the native terminal reports its own (`sizeArgs`). */
  cols?: number;
  rows?: number;
  /** Optional initial prompt appended to the harness launch command (cross-
   *  harness review feature). Backend ignores when undefined. */
  initial_prompt?: string;
  /** Who wrote `initial_prompt`; the backend records it before the harness
   *  starts. */
  prompt_author?: PromptAuthor;
  /** Optional one-shot model + effort override (cross-harness review picker).
   *  Backend ignores when undefined; user-pinned conflicting flags in
   *  `extra_flags` win. */
  model_override?: { model: string; effort?: string };
  initial_run?: ShellRunRequest;
}

/**
 * Initial-spawn stable-size gate. The harness boots at whatever cols/rows the
 * pane's box holds at the moment of spawn — and once a TUI like Ink (Claude
 * Code) emits hard-wrapped text at width N, that text stays at width N in
 * tmux's scrollback forever. If the user launches the app and then maximises
 * the window inside the first second, spawning at once lands the harness at
 * the pre-maximise (small) cols. So the first spawn/reattach waits until the
 * box has held a constant size for `STABLE_SPAWN_QUIET_MS`, capped at
 * `STABLE_SPAWN_HARD_CAP_MS` so a never-settling layout can't deadlock.
 */
const STABLE_SPAWN_QUIET_MS = 150;
const STABLE_SPAWN_HARD_CAP_MS = 500;

/** Duration the "Copied" flash stays visible after a copy (ms). */
const COPY_FLASH_MS = 900;

const MAX_BRIDGE_RECOVERY_ATTEMPTS = 3;
const BRIDGE_RECOVERY_RETRY_MS = 500;
/** Another reattach, Recover or self-heal of the session can take up to ~5 s
 *  (`reattach-in-flight`): retry for 8 s before saying it is busy. */
const REATTACH_IN_FLIGHT_RETRY_MS = 250;
const MAX_REATTACH_IN_FLIGHT_RETRIES = 32;

/** What the pane says while the grid cannot build its terminal
 *  (`nativeSurfaceFailure`), by reason. */
const SURFACE_FAILURE_TEXT: Record<NativeSurfaceFailure["reason"], string> = {
  "display-asleep": "Waiting for the display to wake…",
  "out-of-memory": "Could not create the terminal (out of memory) — retrying",
  unknown: "Could not create the terminal — retrying",
};

/** Whether `terminal_spawn` failed because tmux did not answer in time
 *  (contract 9): the session may exist after all, so the pane does not spawn
 *  again by itself (that would leave a second one), it waits for Retry. */
const isTmuxTimeout = (error: unknown): boolean =>
  typeof error === "string" && error.startsWith("tmux-timeout:");

/** Whether `terminal_reattach` refused because the session is being closed
 *  (contract 9 (d)); `terminal_respawn_dead` and `terminal_self_heal` answer
 *  through it too. It is final: the close removes the session and its removal
 *  event drops every tab showing it. So the pane does nothing more for that
 *  session: no retry, no error, and above all no fresh spawn in its place. A
 *  live pane gets it when a worktree, project or merge removal closes its
 *  session, or when another surface of the session is being closed. */
const isClosedAnswer = (error: unknown): boolean => error === "closed";

type TerminalLifecycleEvent = "mount" | "cleanup" | "spawn" | "reattach" | "recover" | "self-heal";

const lifecycleCounts: Record<TerminalLifecycleEvent, number> = {
  mount: 0,
  cleanup: 0,
  spawn: 0,
  reattach: 0,
  recover: 0,
  "self-heal": 0,
};

function logLifecycle(
  event: TerminalLifecycleEvent,
  surfaceKey: string,
  sessionId: string | null | undefined,
): void {
  if (!import.meta.env.DEV) return;
  lifecycleCounts[event] += 1;
  console.log(`%c[perf] terminal-surface:${event} #${lifecycleCounts[event]}`, "color:#888", {
    surfaceKey,
    sessionId: sessionId ?? null,
  });
}

/** Friendly summary of a process exit code for the exit overlay (Task 6).
 *  `clean` drives the overlay color (neutral vs. destructive). The raw code is
 *  still shown alongside `label` for users who want the exact number. */
interface ExitSummary {
  label: string;
  clean: boolean;
}
function summarizeExitCode(code: number): ExitSummary {
  switch (code) {
    case 0:
      return { label: "Exited cleanly", clean: true };
    case 130:
      // SIGINT (128 + 2) — Ctrl-C / user cancellation.
      return { label: "Cancelled", clean: true };
    case 137:
      // SIGKILL (128 + 9) — usually the OOM killer or a hard kill.
      return { label: "Killed (out of memory?)", clean: false };
    case 143:
      // SIGTERM (128 + 15) — graceful termination request.
      return { label: "Terminated", clean: true };
    default:
      return { label: `Crashed (exit ${code})`, clean: false };
  }
}

type ReconnectHistoryStatus = "live-bridge" | "provider-replay" | "unavailable" | "tmux-timeout";

/** What `terminal_reattach`, `terminal_respawn_dead` and `terminal_self_heal`
 *  answer. `"unavailable"` always means "not now, but still recoverable"
 *  (Contract 3; the backend's only such answer is
 *  `ReconnectResult::unavailable_recoverable`): the pane keeps its session
 *  behind the Recover overlay and never spawns a fresh harness in its place.
 *  `"tmux-timeout"`: tmux did not answer in time (contract 9), so nothing is
 *  known about the session; the pane says tmux is not responding and offers
 *  to try again (`tmuxStalled`). */
interface ReconnectResult {
  sessionId: string;
  historyStatus: ReconnectHistoryStatus;
  message?: string;
}

export const TerminalPane: Component<TerminalPaneProps> = (props) => {
  const fallbackPaneId = createUniqueId();
  const paneId = props.surfaceKey ?? fallbackPaneId;
  let host: HTMLDivElement | undefined;
  // The pane's root element: the in-pane menu is positioned relative to it.
  let shell: HTMLDivElement | undefined;
  // Set on cleanup: work queued behind a gate or an attach slot must not run
  // against an unmounted pane.
  let disposed = false;

  // Exit overlay state: set when the backend reports the process exited naturally.
  const [exitState, setExitState] = createSignal<{ code: number } | null>(null);
  // Bridge-loss recovery UX. `"reconnecting"` is shown during the
  // 3-attempt retry window after `terminal:bridge-lost`; `"lost"` is the
  // persistent banner shown once retries are exhausted, exposing a
  // manual Reconnect button. Reset to `"idle"` once a reattach succeeds.
  const [bridgeRecoveryUiState, setBridgeRecoveryUiState] = createSignal<
    "idle" | "reconnecting" | "lost"
  >("idle");
  // Whether a `terminal_respawn_dead` is in flight from the Recover
  // button. Disables the button + dims the overlay for visual feedback.
  const [respawningDead, setRespawningDead] = createSignal<boolean>(false);
  // Set while a session whose tmux pane is gone (parked since the last
  // reboot) is brought back on first visit. Drives the "been a while" cover so
  // the pane never sits blank while the harness resumes. `longAway` picks the
  // copy: a session untouched for a day or more gets the cobweb line.
  const [waking, setWaking] = createSignal<{ longAway: boolean } | null>(null);
  // tmux did not answer an attach in time: nothing is known about the
  // session, which may well be running. The pane says so and offers Retry,
  // which repeats that attach (`retryAfterStall`); no exit overlay, no
  // Relaunch, no spawn, nothing killed.
  // `spawn`: a spawn timed out; tmux may still have made the session, which
  // then shows in the dock.
  const [tmuxStalled, setTmuxStalled] = createSignal<"attach" | "spawn" | null>(null);
  let retryAfterStall: (() => void) | null = null;
  const retryStalled = (): void => {
    const retry = retryAfterStall;
    retryAfterStall = null;
    setTmuxStalled(null);
    retry?.();
  };

  const [sessionId, setSessionId] = createSignal<string | null>(props.sessionId ?? null);
  const [errorMsg, setErrorMsg] = createSignal<string | null>(null);
  const [copiedFlash, setCopiedFlash] = createSignal<boolean>(false);
  // In-pane find box (⌘F while this pane's terminal has the keyboard). The
  // global cross-pane dock is suppressed for the keystroke (see the ⌘F
  // handler in onMount).
  const [findOpen, setFindOpen] = createSignal<boolean>(false);
  // Right-click menu anchored at the click point. `null` when closed.
  const [contextMenu, setContextMenu] = createSignal<{ x: number; y: number } | null>(null);
  // The link the native terminal reported under the pointer at right-click
  // time, if any; drives the menu's "Open Link" item.
  const [contextMenuLink, setContextMenuLink] = createSignal<string | null>(null);
  // Whether the native terminal had a selection at right-click time: Copy is
  // disabled without one.
  const [contextMenuSelection, setContextMenuSelection] = createSignal(false);

  let copyFlashTimer: ReturnType<typeof setTimeout> | null = null;
  // Runs the initial spawn/reattach decision when the pane is shown;
  // populated in `onMount`.
  let requestInitialDecision: (() => void) | null = null;
  let bridgeRecoveryInFlight = false;
  // A lost bridge noticed while the pane was hidden: recovered once it is
  // shown (`recoverWhenShown`, populated in `onMount`).
  let bridgeLostWhileHidden = false;
  let recoverWhenShown: (() => void) | null = null;
  // Reactive so the "Reconnecting… (N/3)" overlay can show the count live.
  const [bridgeRecoveryAttempts, setBridgeRecoveryAttempts] = createSignal<number>(0);
  let bridgeRecoveryTimer: ReturnType<typeof setTimeout> | null = null;
  // Refs populated inside `onMount` so the JSX overlays can call into the
  // recovery handlers, which close over the lifecycle latches. The JSX doesn't
  // render the buttons until the overlay is shown, by which point onMount has
  // run and the refs are set.
  let recoverDeadPaneRef: (() => void) | null = null;
  let manualReconnectRef: (() => void) | null = null;
  // Relaunch a crashed SHELL pane in place (Task 6): kills the dead session and
  // spawns a fresh one on the same surface. Populated in `onMount`; only wired
  // up for non-harness kinds (harnesses use `recoverDeadPaneRef` / `--resume`).
  let relaunchShellRef: (() => void) | null = null;
  let reattachInFlightTimer: ReturnType<typeof setTimeout> | null = null;
  // Teardown for an in-flight rehydrate-ready gate (Contract 2). Set inside
  // `awaitRehydrateReady` while the gate is pending; cleared once it settles.
  // onCleanup invokes it so an unmount mid-gate stops the 100 ms poll, drops the
  // `"rehydrate:complete"` listener immediately, and prevents the post-gate
  // `decideInitialSurface()` from running against an unmounted pane.
  let cancelRehydrateGate: (() => void) | null = null;
  // Boot bookkeeping for the FIRST attach only: hand back the bounded attach
  // slot and count this pane as restored. Idempotent — retry chains
  // (`reattach-in-flight`, fallback spawn) and onCleanup settle it once at most.
  let releaseAttachSlot: (() => void) | null = null;
  let countedPersistedPane = false;
  const settleInitialAttach = (): void => {
    releaseAttachSlot?.();
    releaseAttachSlot = null;
    if (!countedPersistedPane) return;
    countedPersistedPane = false;
    settlePersistedPane();
  };

  // The size spawn, reattach and recovery send: what the pane's box holds at
  // the current font size. A box that cannot be measured now (hidden) sends
  // the size it last measured; one never measured (a pane hidden since
  // launch) sends none, so tmux keeps the size it has rather than a guess.
  let lastSize: { cols: number; rows: number } | null = null;
  const sizeArgs = (): { cols?: number; rows?: number } => {
    const width = host?.clientWidth ?? 0;
    const height = host?.clientHeight ?? 0;
    if (width > 0 && height > 0) {
      lastSize = calculateTerminalDimensions(width, height, untrack(terminalFontSize));
    }
    return lastSize ? { ...lastSize } : {};
  };

  // Showing a pane releases its initial spawn/reattach decision (a pane that
  // mounted hidden never spawns before it is shown: `trySpawn` refuses while
  // `visible === false`) and the recovery of a bridge lost while it was
  // hidden. `on` runs its callback untracked, so the reads inside stay out of
  // the deps.
  createEffect(
    on(
      () => props.visible !== false,
      (visible) => {
        if (!visible) return;
        requestInitialDecision?.();
        recoverWhenShown?.();
      },
    ),
  );

  // The native terminal that draws this pane's session (contract 7).
  const performNative = (action: NativeTerminalAction): void => {
    const id = sessionId();
    if (id) nativeGridPerform(id, action);
  };
  // The find box's search.
  const nativeFind: PaneNativeSearch = {
    run: (query, direction) => {
      const id = sessionId();
      if (id) nativeGridSearch(id, query, direction);
    },
    result: () => nativeSearchResult(sessionId()),
  };
  // A web control of the pane (find box, menu, jump button) was used: the
  // keyboard goes back to its native terminal. The native grid moves the
  // keyboard by itself only when the focused pane changes.
  const returnKeyboardToNative = (): void => performNative("focus");
  // Close the in-pane menu. Every way it closes (an item chosen, a click or a
  // right-click on its backdrop, the tab menu opening) comes through here, so
  // no path can forget the keyboard: unless `returnKeyboard` is false (Find
  // takes it, the tab menu has it), it goes back to the terminal. That holds
  // for the backdrop too: the grid passes a click on it to the webview, which
  // takes the keyboard from the terminal.
  const closeContextMenu = (returnKeyboard: boolean): void => {
    setContextMenu(null);
    setContextMenuLink(null);
    setContextMenuSelection(false);
    if (returnKeyboard) returnKeyboardToNative();
  };
  // One menu at a time: the tab menu (`tab-menu.tsx`) opening closes this
  // one, which leaves the keyboard to it; this one opening closes the tab
  // menu (`openContextMenu`). Followed only while this one is open.
  createEffect(() => {
    if (contextMenu() && tabMenu()) closeContextMenu(false);
  });
  const openContextMenu = (at: { x: number; y: number }): void => {
    closeTabMenu();
    setContextMenu(at);
  };
  // Open the in-pane find box. The native terminal still holds the keyboard
  // (it handed the ⌘F back, or was right-clicked): hand it to the webview so
  // typing reaches the box.
  const openFind = (): void => {
    setFindOpen(true);
    performNative("blur");
  };

  // Run suggested commands: an agent pane shows its session's current card
  // (`lib/suggestedCommands.ts`), including one that came before it mounted.
  createEffect(
    on(sessionId, (id) => {
      if (!id || !isHarnessKind(props.kind)) return;
      void ensureSuggestedCommandsListener().then(() => seedSuggestion(id));
    }),
  );

  // Shared "Copied" flash for the menu's Copy and Copy All.
  const flashCopied = (): void => {
    setCopiedFlash(true);
    if (copyFlashTimer !== null) clearTimeout(copyFlashTimer);
    copyFlashTimer = setTimeout(() => {
      copyFlashTimer = null;
      setCopiedFlash(false);
    }, COPY_FLASH_MS);
  };
  // Copy: the native terminal copies its own selection (the menu offers it
  // only when there is one).
  const copySelection = (): void => {
    if (!contextMenuSelection()) return;
    performNative("copy");
    flashCopied();
  };
  // Copy All: the session's whole text from tmux (the normal buffer's history
  // and screen, then the alternate screen when a program has one up), as
  // plain text.
  //
  // The text comes from the backend, and WebKit rejects a clipboard write
  // that starts after an `await` (outside the click). So the write starts
  // here, synchronously, with the text still pending (`writePendingText`);
  // this must be called synchronously from the click, as the menu's `run`
  // does. An empty pane copies nothing and leaves the clipboard alone. A
  // failure is reported like a failed session-reference copy, and only a
  // write that went through flashes "Copied".
  const copyAll = async (): Promise<void> => {
    const id = sessionId();
    if (!id) return;
    type PaneText = { sessionId: string; normal: string; alternate: string | null };
    const nothingToCopy = new Error("nothing to copy");
    const text = invoke<PaneText[]>("terminal_capture_text", { sessionIds: [id] }).then((hits) => {
      const hit = hits.find((h) => h.sessionId === id);
      if (!hit) throw new Error("No text came back for this session.");
      const all = [hit.normal, hit.alternate ?? ""]
        .map((part) => part.replace(/\s+$/, ""))
        .filter((part) => part.length > 0)
        .join("\n");
      if (!all) throw nothingToCopy;
      return all;
    });
    try {
      await writePendingText(text);
    } catch (err) {
      // A failed capture also rejects the write that waited on it: ask the
      // capture which of the two went wrong.
      const cause = await text.then(
        () => null,
        (e: unknown) => e,
      );
      if (cause === nothingToCopy) return;
      if (cause !== null) {
        console.warn("[TerminalPane] terminal_capture_text (copy all) failed", cause);
      }
      const reason = (e: unknown): string => (e instanceof Error ? e.message : String(e));
      toast.error("Could not copy the pane's text", {
        description: cause !== null ? reason(cause) : `Clipboard write failed: ${reason(err)}`,
      });
      return;
    }
    flashCopied();
  };
  const paste = (): void => performNative("paste");
  const selectAll = (): void => performNative("select-all");
  const scrollToTop = (): void => performNative("scroll-to-top");
  const clear = (): void => performNative("clear");
  const copyReference = (): Promise<boolean> => copySessionReference(sessionId());
  const openLink = (uri: string): void => {
    void openUrl(uri).catch((e) => console.warn("[TerminalPane] openUrl failed", e));
  };
  const openInTerminalApp = async (id: string): Promise<void> => {
    try {
      await invoke("terminal_open_external", { sessionId: id });
    } catch (e) {
      console.warn("[TerminalPane] terminal_open_external failed", e);
    }
  };

  onMount(() => {
    if (!host) return;
    logLifecycle("mount", paneId, props.sessionId ?? null);

    // Gated spawn. Harnesses (Ink-based TUIs) paint their banner at the moment
    // of attach, so the very first frame should land at about the real
    // viewport size: wait until the box has settled (`stableHostSize`) before
    // the backend creates the tmux session.
    //
    // Reattach path: with a persisted `sessionId`, the backend opens a new
    // bridge to the surviving tmux session instead of creating one, and seeds
    // the native terminal from it. On failure (session gone after a reboot,
    // registry mismatch) fall back to `trySpawn`.
    let hasSpawned = false;
    const persistedSessionId = props.sessionId;
    let persistedSessionMissing = false;
    // The session the next fresh spawn continues: set when reattaching the
    // persisted session failed (its tmux session is gone — after a reboot,
    // typically), cleared once a spawn took it or the pane relaunches. The
    // backend puts that session's stored snapshot into the new session's
    // native terminal (`native_grid_replay_snapshot`), so the new session
    // shows the old history above its first screen. See `trySpawn`.
    let continueFromSessionId: string | null = null;
    if (persistedSessionId) {
      registerPersistedPane();
      countedPersistedPane = true;
    }
    // The focused pane is "usable" the moment its first attach resolves: mark
    // the startup metric.
    const markInteractive = (): void => {
      if (props.active) markBoot("first-interactive");
    };
    let reattachInFlightRetries = 0;

    const owningTabAlive = (): boolean => {
      if (!props.cellId || !props.tabId) return true;
      return isTabAlive(props.cellId, props.tabId);
    };
    // The pane's tab was closed while an attach was in flight (contract 9 (d)
    // lets a reattach finish before the close): what the attach resolves
    // with must not reach the stores, or a closed session gets its agent
    // state back.
    const abandoned = (): boolean => disposed && !owningTabAlive();
    // An attach that tmux did not answer in time (`tmux-timeout`): show the
    // stall, keep the session and its latches, and let Retry run `retry`.
    const stall = (
      message: string | undefined,
      retry: () => void,
      what: "attach" | "spawn" = "attach",
    ): void => {
      console.warn("[TerminalPane] tmux did not answer in time", message);
      retryAfterStall = retry;
      setExitState(null);
      setErrorMsg(null);
      setBridgeRecoveryUiState("idle");
      setTmuxStalled(what);
    };
    // A fresh spawn can resolve after the user closed this pane's tab, and the
    // pane can still be awaiting something before it hands the new session to
    // the tab. The close killed the session the tab held, never this one, and
    // handed to the gone tab it would run on with nothing showing it and (for
    // a project-less shell) no way to close it. So kill it the way the close
    // does and drop the spawn: checked when `terminal_spawn` resolves and
    // again after every later `await` before the hand-over. Only a closed tab
    // counts: a pane that merely left the grid while its tab lives on (a split
    // undone before its spawn returned) still hands the session over, and
    // `setTabSessionId` docks that tab. A session some tab already shows is
    // never killed here.
    const killIfTabClosed = (id: string, context: string): boolean => {
      if (owningTabAlive() || placedSessionIds().has(id)) return false;
      requestTerminalKill(id, `TerminalPane ${context}`);
      return true;
    };

    // Every attach (spawn, reattach, recovery, self-heal) runs in an attach
    // slot, so a burst of them (boot, a tmux restart dropping every bridge)
    // stays bounded and the focused pane goes first (`attachScheduler.ts`):
    // the first attach in the slot the initial decision took, any later one
    // in a slot of its own. `start` sends the command once the slot is there.
    const attachPriority = (): AttachPriority =>
      props.active ? 0 : props.visible === false ? 2 : 1;
    const runAttach = (start: () => Promise<unknown>): void => {
      // The initial slot serves one attach. Taken out here, so an attach
      // started from inside this one (a reattach that fails and falls back to
      // a spawn) queues for a slot of its own instead of running on a slot
      // this attach is about to release.
      const initial = releaseAttachSlot;
      if (initial) {
        releaseAttachSlot = null;
        void start().finally(initial);
        return;
      }
      void acquireAttachSlot(attachPriority()).then((release) => {
        if (disposed) {
          release();
          return;
        }
        void start().finally(release);
      });
    };

    const reattachSession = (
      targetSessionId: string,
      options: { fallbackToSpawn: boolean; reason: "reattach" | "recover" },
    ): void => {
      if (!targetSessionId || disposed) return;
      // This attach supersedes a `reattach-in-flight` retry still pending.
      // A retry's own call clears the timer before it gets here, so a timer
      // still set means a new attach (a Reconnect) took over: it starts its
      // own retry budget instead of inheriting the one nearly spent.
      if (reattachInFlightTimer !== null) {
        clearTimeout(reattachInFlightTimer);
        reattachInFlightTimer = null;
        reattachInFlightRetries = 0;
      }
      // Mark as spawned synchronously so a retrigger doesn't race into
      // trySpawn while we're still negotiating with the backend.
      hasSpawned = true;
      setSessionId(targetSessionId);
      if (options.reason === "recover") {
        bridgeRecoveryInFlight = true;
        setBridgeRecoveryUiState("reconnecting");
      }
      logLifecycle(options.reason, paneId, targetSessionId);
      runAttach(() =>
        invoke<ReconnectResult>("terminal_reattach", {
          args: {
            session_id: targetSessionId,
            kind: props.kind,
            project_slug: props.projectSlug,
            worktree_id: props.worktreeId,
            ...sizeArgs(),
          },
        })
          .then((result) => {
            if (abandoned()) return;
            const id = result.sessionId;
            reattachInFlightRetries = 0;
            bridgeRecoveryInFlight = false;
            setBridgeRecoveryAttempts(0);
            if (result.historyStatus === "tmux-timeout") {
              stall(result.message, () => reattachSession(targetSessionId, options));
              return;
            }
            markInteractive();
            setBridgeRecoveryUiState("idle");
            setErrorMsg(null);
            setExitState(null);
            props.onSpawned?.(id);
            if (result.historyStatus === "unavailable") {
              // Contract 3: the tracked harness row survives but the in-place
              // resume couldn't commit right now. Surface the Recover overlay
              // (its button drives `recoverDeadPaneRef` → terminal_respawn_dead)
              // instead of abandoning the `harness_session_id`. Do NOT set
              // `persistedSessionMissing` / fall through to a fresh spawn.
              setSessionId(targetSessionId);
              setExitState({ code: 0 });
              setErrorMsg(result.message ?? "History recovery is unavailable for this pane");
              return;
            }
            // Pull the harness state the backend seeded from `sessions.toml`.
            // Runs once per reattach; the live `agent-state-changed` stream
            // takes over afterwards. Without this pull the reloaded pane
            // would render as idle until the first real hook fired, masking
            // any waiting-for-input harness across the restart.
            if (isHarnessKind(props.kind)) {
              void hydrateHarnessStateAfterReattach(id, props.kind);
            }
          })
          .catch((e: unknown) => {
            bridgeRecoveryInFlight = false;
            if (disposed) return;
            if (isClosedAnswer(e)) {
              // `hasSpawned` stays latched, so no later show spawns either.
              setBridgeRecoveryUiState("idle");
              return;
            }
            const message = String(e);
            if (message.includes("reattach-in-flight")) {
              // `hasSpawned` stays latched while the retry is pending: the
              // session is busy, not gone, and a show or a box change in the
              // meantime must neither start a second reattach nor (for a pane
              // whose session it spawned itself) spawn a fresh session in its
              // place.
              setSessionId(targetSessionId);
              if (reattachInFlightRetries >= MAX_REATTACH_IN_FLIGHT_RETRIES) {
                reattachInFlightRetries = 0;
                setErrorMsg("Reattach is still busy; try reconnecting this pane again.");
                if (options.fallbackToSpawn) {
                  // The first reattach of the persisted session: a later show
                  // or box change tries it again (`decideInitialSurface`).
                  hasSpawned = false;
                } else {
                  // A bridge recovery: the Reconnect button tries it again.
                  setBridgeRecoveryUiState("lost");
                }
                return;
              }
              reattachInFlightRetries += 1;
              if (reattachInFlightTimer !== null) clearTimeout(reattachInFlightTimer);
              reattachInFlightTimer = setTimeout(() => {
                reattachInFlightTimer = null;
                reattachSession(targetSessionId, options);
              }, REATTACH_IN_FLIGHT_RETRY_MS);
              return;
            }
            if (!options.fallbackToSpawn) {
              console.warn("[TerminalPane] bridge recovery reattach failed", e);
              if (bridgeRecoveryAttempts() < MAX_BRIDGE_RECOVERY_ATTEMPTS) {
                setBridgeRecoveryUiState("reconnecting");
                bridgeRecoveryTimer = setTimeout(() => {
                  bridgeRecoveryTimer = null;
                  recoverBridge(targetSessionId);
                }, BRIDGE_RECOVERY_RETRY_MS);
                return;
              }
              // Retries exhausted — show the persistent "Connection
              // lost — Reconnect" banner instead of the dead-process
              // exit overlay. The bridge died; the inner harness may
              // still be alive on the tmux server.
              setBridgeRecoveryUiState("lost");
              return;
            }
            console.warn("[TerminalPane] terminal_reattach failed", e);
            persistedSessionMissing = true;
            hasSpawned = false;
            continueFromSessionId = targetSessionId;
            setSessionId(null);
            setErrorMsg(null);
            trySpawn();
          }),
      );
    };

    const tryReattach = (): void => {
      if (hasSpawned || !persistedSessionId) return;
      if (persistedSessionMissing) {
        trySpawn();
        return;
      }
      reattachSession(persistedSessionId, { fallbackToSpawn: true, reason: "reattach" });
    };

    // Recover a lost bridge (`terminal:bridge-lost`, a retry, the Reconnect
    // button). Only a shown pane does it at once; a hidden one (another
    // project's, a parked one) waits until it is shown.
    function recoverBridge(targetSessionId: string): void {
      if (bridgeRecoveryInFlight || disposed) return;
      if (props.visible === false) {
        bridgeLostWhileHidden = true;
        return;
      }
      setBridgeRecoveryAttempts((n) => n + 1);
      reattachSession(targetSessionId, { fallbackToSpawn: false, reason: "recover" });
    }
    function resumeRecoveryWhenShown(): void {
      if (!bridgeLostWhileHidden) return;
      bridgeLostWhileHidden = false;
      const id = sessionId();
      if (id && !exitState()) recoverBridge(id);
    }
    recoverWhenShown = resumeRecoveryWhenShown;
    // Surface the closure-bound handlers to the JSX layer below.
    function reconnectManually(): void {
      const id = sessionId();
      if (!id) return;
      setBridgeRecoveryAttempts(0);
      setBridgeRecoveryUiState("reconnecting");
      recoverBridge(id);
    }
    manualReconnectRef = reconnectManually;
    // Post-reboot recovery: the previous tmux server is gone but the
    // backend kept this pane's tracked row (with `harness_session_id`)
    // alive and tagged the ghost as `recoverable_after_reboot`. Instead
    // of going through the normal reattach → "not-found" → trySpawn
    // fallback (which loses the harness session id by creating a fresh
    // chat), invoke `terminal_respawn_dead` directly so the harness
    // resumes its own conversation via `--resume <id>`. The Rust path
    // already creates the missing tmux session lazily when it sees
    // `resume_after_attach: true` and no live session.
    const LONG_AWAY_MS = 24 * 60 * 60 * 1000;
    const isLongAway = (targetSessionId: string): boolean => {
      const record = terminalStore.byId[targetSessionId];
      if (!record) return false;
      const lastTouched = record.lastPrompt?.submittedAtMs ?? record.created_unix * 1000;
      return Date.now() - lastTouched >= LONG_AWAY_MS;
    };
    const tryRecoverAfterReboot = (targetSessionId: string): void => {
      if (hasSpawned || disposed) return;
      if (!isHarnessKind(props.kind)) return;
      hasSpawned = true;
      setSessionId(targetSessionId);
      setRespawningDead(true);
      setWaking({ longAway: isLongAway(targetSessionId) });
      logLifecycle("recover", paneId, targetSessionId);
      runAttach(() =>
        invoke<ReconnectResult>("terminal_respawn_dead", {
          args: {
            session_id: targetSessionId,
            kind: props.kind,
            project_slug: props.projectSlug,
            worktree_id: props.worktreeId,
            ...sizeArgs(),
          },
        })
          .then((result) => {
            setRespawningDead(false);
            setWaking(null);
            if (abandoned()) return;
            if (result.historyStatus === "tmux-timeout") {
              stall(result.message, recoverDeadPane);
              return;
            }
            markInteractive();
            if (result.historyStatus === "unavailable") {
              // Contract 3: the in-place `--resume` couldn't commit right now,
              // but the tracked harness row survives — the conversation can
              // still be recovered later via the Recover overlay. KEEP the
              // recoverable ghost and surface the Recover overlay (its button
              // drives `recoverDeadPaneRef` -> terminal_respawn_dead) instead
              // of abandoning the `harness_session_id` by falling through to a
              // fresh empty chat. Never a fresh spawn here.
              setErrorMsg(result.message ?? "Provider recovery is unavailable for this pane");
              setSessionId(targetSessionId);
              setExitState({ code: 0 });
              return;
            }
            setSessionId(result.sessionId);
            setExitState(null);
            setErrorMsg(null);
            setBridgeRecoveryAttempts(0);
            setBridgeRecoveryUiState("idle");
            props.onSpawned?.(result.sessionId);
            if (isHarnessKind(props.kind)) {
              void hydrateHarnessStateAfterReattach(result.sessionId, props.kind);
            }
          })
          .catch((e: unknown) => {
            setRespawningDead(false);
            setWaking(null);
            if (disposed || isClosedAnswer(e)) return;
            console.warn("[TerminalPane] reboot-recover terminal_respawn_dead failed", e);
            // A hard failure here says nothing about the conversation: the
            // tracked row (and its `harness_session_id`) is still on disk. Keep
            // the pane on its session behind the Recover overlay instead of
            // releasing the spawn gate — that silently replaced the pane with a
            // fresh, empty harness and orphaned the old conversation.
            setSessionId(targetSessionId);
            setExitState({ code: 0 });
            setErrorMsg(`Could not bring this session back: ${String(e)}`);
          }),
      );
    };

    function recoverDeadPane(): void {
      if (respawningDead()) return;
      if (!isHarnessKind(props.kind)) return;
      const id = sessionId();
      if (!id || disposed) return;
      setRespawningDead(true);
      logLifecycle("recover", paneId, id);
      runAttach(() =>
        invoke<ReconnectResult>("terminal_respawn_dead", {
          args: {
            session_id: id,
            kind: props.kind,
            project_slug: props.projectSlug,
            worktree_id: props.worktreeId,
            ...sizeArgs(),
          },
        })
          .then((result) => {
            setRespawningDead(false);
            if (abandoned()) return;
            if (result.historyStatus === "tmux-timeout") {
              stall(result.message, recoverDeadPane);
              return;
            }
            if (result.historyStatus === "unavailable") {
              setErrorMsg(result.message ?? "Provider recovery is unavailable for this pane");
              return;
            }
            setSessionId(result.sessionId);
            setExitState(null);
            setErrorMsg(null);
            setBridgeRecoveryAttempts(0);
            setBridgeRecoveryUiState("idle");
            if (isHarnessKind(props.kind)) {
              void hydrateHarnessStateAfterReattach(id, props.kind);
            }
          })
          .catch((e: unknown) => {
            setRespawningDead(false);
            if (disposed || isClosedAnswer(e)) return;
            console.warn("[TerminalPane] terminal_respawn_dead failed", e);
            setErrorMsg(String(e));
          }),
      );
    }
    recoverDeadPaneRef = recoverDeadPane;

    const trySpawn = (): void => {
      if (hasSpawned || disposed) return;
      if (props.visible === false) return;
      if (!owningTabAlive()) return;
      // Mark as spawned synchronously so a retrigger can't double-fire.
      hasSpawned = true;
      logLifecycle("spawn", paneId, sessionId());
      runAttach(() => {
        const args: SpawnArgs = {
          project_slug: props.projectSlug,
          worktree_id: props.worktreeId,
          kind: props.kind,
          cwd: props.cwd,
          ...sizeArgs(),
          initial_prompt: props.initialPrompt,
          prompt_author: props.promptAuthor,
          model_override: props.modelOverride,
          initial_run: props.initialRun,
        };
        return invoke<string>("terminal_spawn", { args })
          .then(async (id) => {
            // The owning tab can be closed while this spawn is still in flight.
            if (killIfTabClosed(id, "spawn")) {
              continueFromSessionId = null;
              return;
            }
            // A spawn that replaces a persisted session that is gone continues
            // its history: the backend puts the old session's stored snapshot
            // into the new session's native terminal, above its first screen,
            // and keeps it in the new session's snapshots. It must be told
            // before anything names the new session — the pane taking it, the
            // tab, and with it the grid snapshot that routes it — so the replay
            // rides in that terminal's first seed. Resolves false when there was
            // nothing to continue; a failure only loses the old rows.
            const from = continueFromSessionId;
            continueFromSessionId = null;
            if (from && from !== id) {
              await invoke<boolean>("native_grid_replay_snapshot", {
                sessionId: id,
                fromSessionId: from,
              }).catch((e: unknown) => {
                console.warn("[TerminalPane] native_grid_replay_snapshot failed", e);
              });
              // The tab can also close during the replay. Nothing names the new
              // session yet, so that close could not kill it either.
              if (killIfTabClosed(id, "spawn after replay")) return;
            }
            setSessionId(id);
            // A fresh session is live — whatever the failed reattach/recover
            // before it reported no longer describes this pane.
            setErrorMsg(null);
            props.onSpawned?.(id);
            markInteractive();
          })
          .catch((e: unknown) => {
            if (disposed) return;
            props.onSpawnError?.(e);
            if (isTmuxTimeout(e)) {
              // `hasSpawned` stays latched: no box change spawns again.
              stall(
                String(e),
                () => {
                  hasSpawned = false;
                  trySpawn();
                },
                "spawn",
              );
              return;
            }
            console.error("[TerminalPane] terminal_spawn failed", e);
            setErrorMsg(String(e));
            // Spawn failed — let a later show or box change retry by releasing
            // the gate.
            hasSpawned = false;
          });
      });
    };

    // Relaunch a crashed SHELL in place (Task 6). Harnesses get `--resume` via
    // `recoverDeadPaneRef`; a plain shell has no conversation to resume, so the
    // "relaunch" is simply: drop the dead session id, clear the exit overlay,
    // reset the spawn gate, and run a fresh `trySpawn` on the same surface.
    // The dead session is closed the way a tab close does it (marked closing,
    // so the dock never lists it while its kill runs).
    function relaunchShell(): void {
      if (isHarnessKind(props.kind)) return;
      requestTerminalKill(sessionId() ?? undefined, "TerminalPane relaunch");
      setExitState(null);
      setErrorMsg(null);
      setSessionId(null);
      persistedSessionMissing = true;
      // A relaunch starts clean: no history carried over from the dead shell.
      continueFromSessionId = null;
      hasSpawned = false;
      trySpawn();
    }
    relaunchShellRef = relaunchShell;

    // Unified first-mount spawn/reattach decision. Every entry point (the
    // stable-size gate and a show) routes through here so the
    // `recoverable_after_reboot` flag is honoured consistently. It is read
    // fresh on every call (not captured), so a late-arriving recover ghost
    // (see the rehydrate-race finding) still routes to recovery as long as
    // `hasSpawned` hasn't latched.
    //
    // 4-way decision:
    //   1. recoverable-after-reboot harness  -> tryRecoverAfterReboot (--resume)
    //   2. persisted && !missing             -> tryReattach
    //   3. (structured-unavailable is handled inside reattach -> Recover overlay)
    //   4. else                              -> trySpawn (fresh session)
    const decideInitialSurface = (): void => {
      if (hasSpawned) return;
      if (
        persistedSessionId &&
        !persistedSessionMissing &&
        props.recoverableAfterReboot &&
        isHarnessKind(props.kind)
      ) {
        tryRecoverAfterReboot(persistedSessionId);
      } else if (persistedSessionId && !persistedSessionMissing) {
        tryReattach();
      } else {
        trySpawn();
      }
    };

    // Contract 2 (rehydrate-complete gate). A pane with a persisted session must
    // not commit to spawn/reattach before the backend rehydrate has had a chance
    // to mark recover sessions with `recoverable_after_reboot` — otherwise the
    // ghost-upsert lands AFTER the pane already reattached -> not-found ->
    // trySpawn (fresh harness, lost conversation). The shared gate in
    // `lib/rehydrateGate.ts` releases this pane as soon as its OWN row is
    // known (`terminal-session-upserted`), or when the whole rehydrate latches
    // (`terminal_rehydrate_ready` / `"rehydrate:complete"` / hard timeout), so
    // a stuck backend can never hang the pane. Resolves at most once.
    let rehydrateGateSettled = false;
    // Resolves to `true` when the gate settled normally and the caller should
    // run the decision, or `false` when the gate was cancelled by onCleanup
    // (pane unmounted mid-gate) — in which case the caller must NOT run
    // `decideInitialSurface()` on the torn-down pane.
    const awaitRehydrateReady = (): Promise<boolean> => {
      // Panes with no persisted session can't be recover candidates — spawn
      // immediately, don't pay the gate latency.
      if (!persistedSessionId) return Promise.resolve(true);
      return new Promise<boolean>((resolve) => {
        let done = false;
        cancelRehydrateGate = (): void => {
          if (done) return;
          done = true;
          cancelRehydrateGate = null;
          resolve(false);
        };
        void awaitSessionReady(persistedSessionId).then(() => {
          if (done) return;
          done = true;
          rehydrateGateSettled = true;
          cancelRehydrateGate = null;
          resolve(true);
        });
      });
    };

    // Run the initial decision once rehydrate has settled (or timed out) AND a
    // bounded attach slot is free. `initialDecisionStarted` stays latched
    // through both waits so a show can't skip the queue; later retries
    // (post-gate) call decideInitialSurface directly because
    // rehydrateGateSettled short-circuits the await, and take their own slot
    // (`runAttach`).
    // ponytail: priority sampled once at enqueue; add a bump() if switching
    // projects mid-boot feels slow.
    let initialDecisionStarted = false;
    const runGatedInitialDecision = (): void => {
      if (hasSpawned || disposed) return;
      if (initialDecisionStarted) return;
      if (rehydrateGateSettled || !persistedSessionId) {
        decideInitialSurface();
        return;
      }
      initialDecisionStarted = true;
      void awaitRehydrateReady().then(async (shouldDecide) => {
        // Skip the decision when the gate was cancelled by onCleanup.
        if (!shouldDecide) {
          initialDecisionStarted = false;
          return;
        }
        const release = await acquireAttachSlot(attachPriority());
        initialDecisionStarted = false;
        if (disposed) {
          // Unmounted while queued.
          release();
          return;
        }
        releaseAttachSlot = release;
        decideInitialSurface();
        // Bailed before invoking (hidden, tab gone): free the slot now; the
        // next show runs the decision ungated.
        if (!hasSpawned) settleInitialAttach();
      });
    };

    // Opened once the box has settled (`stableHostSize` below). From then on
    // a show, or a change of the box while nothing is attached yet (a spawn
    // that failed), runs the decision too.
    let initialSpawnGateOpen = false;
    function runInitialDecisionIfOpen(): void {
      if (initialSpawnGateOpen) runGatedInitialDecision();
    }
    requestInitialDecision = runInitialDecisionIfOpen;
    onCleanup(
      observePaneBox(host, () => {
        if (!hasSpawned) requestInitialDecision?.();
      }),
    );

    let selfHealInFlight = false;
    const selfHeal = (): void => {
      if (selfHealInFlight || disposed) return;
      if (!isHarnessKind(props.kind)) return;
      const id = sessionId();
      if (!id) return;
      selfHealInFlight = true;
      hasSpawned = true;
      setExitState(null);
      setErrorMsg(null);
      setBridgeRecoveryAttempts(0);
      setBridgeRecoveryUiState("reconnecting");
      logLifecycle("self-heal", paneId, id);
      runAttach(() =>
        invoke<ReconnectResult>("terminal_self_heal", {
          args: {
            session_id: id,
            kind: props.kind,
            project_slug: props.projectSlug,
            worktree_id: props.worktreeId,
            ...sizeArgs(),
          },
        })
          .then((result) => {
            selfHealInFlight = false;
            if (abandoned()) return;
            if (result.historyStatus === "tmux-timeout") {
              stall(result.message, selfHeal);
              return;
            }
            if (result.historyStatus === "unavailable") {
              setErrorMsg(result.message ?? "Provider recovery is unavailable for this pane");
              setBridgeRecoveryUiState("idle");
              return;
            }
            const nextId = result.sessionId;
            setSessionId(nextId);
            props.onSpawned?.(nextId);
            updateSessionState(nextId, props.kind, "idle");
            applyAgentStateToTerminal(nextId, "idle");
            setBridgeRecoveryAttempts(0);
            setBridgeRecoveryUiState("idle");
          })
          .catch((e: unknown) => {
            selfHealInFlight = false;
            setBridgeRecoveryUiState("idle");
            if (disposed || isClosedAnswer(e)) return;
            console.warn("[TerminalPane] terminal_self_heal failed", e);
            setErrorMsg(String(e));
          }),
      );
    };

    // Wait for the box's measured size to be stable for STABLE_SPAWN_QUIET_MS,
    // with a hard cap of STABLE_SPAWN_HARD_CAP_MS (see the constants).
    // Resolves at once without ResizeObserver.
    const stableHostSize: Promise<void> = (() => {
      if (typeof ResizeObserver === "undefined" || !host) {
        return Promise.resolve();
      }
      const target = host;
      return new Promise<void>((resolve) => {
        let lastWidth = target.offsetWidth;
        let lastHeight = target.offsetHeight;
        let quietTimer: ReturnType<typeof setTimeout> | null = null;
        let hardCapTimer: ReturnType<typeof setTimeout> | null = null;
        let stopObserving: (() => void) | null = null;
        let settled = false;
        const finish = (): void => {
          if (settled) return;
          settled = true;
          if (quietTimer !== null) clearTimeout(quietTimer);
          if (hardCapTimer !== null) clearTimeout(hardCapTimer);
          stopObserving?.();
          resolve();
        };
        const armQuiet = (): void => {
          if (quietTimer !== null) clearTimeout(quietTimer);
          quietTimer = setTimeout(finish, STABLE_SPAWN_QUIET_MS);
        };
        const observer = new ResizeObserver(() => {
          const w = target.offsetWidth;
          const h = target.offsetHeight;
          if (w === lastWidth && h === lastHeight) return;
          lastWidth = w;
          lastHeight = h;
          armQuiet();
        });
        observer.observe(target);
        stopObserving = () => observer.disconnect();
        onCleanup(finish);
        armQuiet();
        hardCapTimer = setTimeout(finish, STABLE_SPAWN_HARD_CAP_MS);
      });
    })();

    void stableHostSize.then(() => {
      requestAnimationFrame(() => {
        if (disposed) return;
        // Unified gated decision: routes recover-after-reboot panes to
        // tryRecoverAfterReboot (--resume), persisted panes to tryReattach,
        // and otherwise trySpawn. The rehydrate gate inside ensures a Recover
        // ghost that lands late still routes to recovery before hasSpawned
        // latches. From here on a show runs it too.
        initialSpawnGateOpen = true;
        runGatedInitialDecision();
      });
    });

    // Font-zoom shortcuts (⌘=/⌘+ in, ⌘-/⌘_ out, ⌘0 reset), on the window's
    // capture phase — they aren't bound in the keymap, so there's no handler
    // to race. The native terminal's Command chords reach the web replayed as
    // a `keydown` on `window` (`replayNativeKey` in `lib/nativeGrid.ts`).
    // Only the focused pane gets them (`paneEvents.ts`), for a key that no
    // web element has taken: one aimed at the window or the page body (that is
    // where a replayed chord lands), or at this pane's own shell. The pane
    // that acts stops the event. The font size is app-wide; the native grid
    // pushes it to every native terminal.
    const ownsKey = (e: KeyboardEvent): boolean => {
      const target = e.target;
      // Not an element: the window or the document, where a replayed chord lands.
      if (!(target instanceof Element)) return true;
      if (target === document.body || target === document.documentElement) return true;
      return target.closest("[data-pane-id]")?.getAttribute("data-pane-id") === paneId;
    };
    const onPaneShortcut = (e: KeyboardEvent): void => {
      const mod = e.metaKey || e.ctrlKey;
      if (!mod || e.altKey) return;
      if (!ownsKey(e)) return;
      // Font zoom: ⌘=/⌘+ in, ⌘-/⌘_ out, ⌘0 reset. `=` and `+` share a physical
      // key; accept both code and key forms so layouts without Shift still hit.
      if (e.key === "=" || e.key === "+") {
        e.preventDefault();
        e.stopImmediatePropagation();
        nudgeTerminalFontSize(1);
        return;
      }
      if (e.key === "-" || e.key === "_") {
        e.preventDefault();
        e.stopImmediatePropagation();
        nudgeTerminalFontSize(-1);
        return;
      }
      if (e.key === "0") {
        e.preventDefault();
        e.stopImmediatePropagation();
        resetTerminalFontSize();
      }
    };

    // A right-click on the pane's native body: the native grid hands it back
    // (a `context-menu` event with `area: "body"`), and the pane opens its
    // menu at the click point, with what the native terminal reported under
    // it (its selection, a link). Matched by session, or by layout pane and
    // tab; only a shown pane answers.
    const onNativeContextMenu = (detail: NativePaneContextMenuDetail): void => {
      if (props.visible === false || !shell) return;
      const id = sessionId();
      const mine = detail.sessionId
        ? detail.sessionId === id
        : !!props.cellId &&
          detail.paneId === props.cellId &&
          (!detail.tabId || detail.tabId === props.tabId);
      if (!mine) return;
      const rect = shell.getBoundingClientRect();
      setContextMenuLink(detail.link ?? null);
      setContextMenuSelection(detail.hasSelection === true);
      openContextMenu({ x: detail.x - rect.left, y: detail.y - rect.top });
    };

    // The events this pane answers, through one listener each for all panes
    // (`paneEvents.ts`): by session, or as the focused pane.
    const events = attachPaneEvents({
      place: () => ({ cellId: props.cellId, tabId: props.tabId }),
      // The backend's pane-death monitor: the shell or harness exited (Ctrl-D,
      // Ctrl-C, a crash). The pane shows its exit overlay instead of closing.
      processExited: (exitCode) => {
        setTmuxStalled(null);
        setExitState({ code: exitCode });
      },
      bridgeLost: () => {
        const id = sessionId();
        if (!id || exitState()) return;
        if (bridgeRecoveryAttempts() >= MAX_BRIDGE_RECOVERY_ATTEMPTS) {
          // Auto-retries already exhausted — surface the persistent
          // "Connection lost" banner so the user can manually trigger
          // another attempt.
          setBridgeRecoveryUiState("lost");
          return;
        }
        recoverBridge(id);
      },
      selfHeal,
      contextMenu: onNativeContextMenu,
      // ⌘F (in-pane find) comes through the SINGLE keymap `global-search`
      // handler: the dock asks (`PANE_FIND_REQUESTED_EVENT`) when a pane owns
      // the keyboard or a native terminal handed the chord back
      // (`isReplayedNativeKey`), and the focused pane answers.
      findRequested: openFind,
      key: onPaneShortcut,
    });
    createEffect(() => events.setSession(sessionId()));
    createEffect(() => events.setFocused(props.active === true));
    onCleanup(events.detach);

    // Register in the terminal registry: other code reads it to know a session
    // has a mounted pane (the dock's orphan check).
    createEffect(() => {
      registerTerminal({
        paneId,
        sessionId: sessionId(),
        kind: props.kind,
        projectSlug: props.projectSlug ?? null,
        worktreeId: props.worktreeId ?? null,
      });
    });
  });

  onCleanup(() => {
    logLifecycle("cleanup", paneId, sessionId());
    disposed = true;
    requestInitialDecision = null;
    recoverWhenShown = null;
    unregisterTerminal(paneId);
    if (copyFlashTimer !== null) {
      clearTimeout(copyFlashTimer);
      copyFlashTimer = null;
    }
    if (bridgeRecoveryTimer !== null) {
      clearTimeout(bridgeRecoveryTimer);
      bridgeRecoveryTimer = null;
    }
    if (reattachInFlightTimer !== null) {
      clearTimeout(reattachInFlightTimer);
      reattachInFlightTimer = null;
    }
    // Tear down an in-flight rehydrate-ready gate (Contract 2): stops the 100 ms
    // poll + drops the `"rehydrate:complete"` listener immediately and prevents
    // the post-gate decision from running on this unmounted pane.
    cancelRehydrateGate?.();
    cancelRehydrateGate = null;
    settleInitialAttach();
    recoverDeadPaneRef = null;
    manualReconnectRef = null;
    relaunchShellRef = null;
  });

  // Run a menu action (synchronously: a clipboard write must start inside the
  // click), then dismiss and give the keyboard back to the terminal, except
  // for Find, which takes it.
  const runMenuAction = (fn: () => unknown, keepKeyboard = false): void => {
    void Promise.resolve(fn());
    closeContextMenu(!keepKeyboard);
  };
  const menuItemClass =
    "focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover";

  return (
    <div
      class="terminal-pane-shell relative flex h-full min-h-0 w-full min-w-0 flex-col overflow-hidden rounded-lg"
      data-pane-id={paneId}
      data-session-id={sessionId() ?? ""}
      data-testid="terminal-pane"
      ref={(el) => {
        shell = el;
      }}
      onContextMenu={(e) => {
        // The menu opens from the native terminal's right-click
        // (`onNativeContextMenu`), which knows the selection and the link
        // under the pointer. A right-click reaching the web is on the empty
        // sheet before the session is drawn: nothing to act on.
        e.preventDefault();
      }}
    >
      {/* The terminal's place: empty, the native terminal draws over it. It
          is measured for the size an attach sends, and marked so the native
          grid's overlay scan can tell it from the pane's web overlays beside
          it (`findGridOverlays`). */}
      <div
        ref={(el) => {
          host = el;
        }}
        class="min-h-0 min-w-0 flex-1 overflow-hidden"
        data-terminal-host
      />
      <Show when={isHarnessKind(props.kind) ? sessionId() : undefined}>
        {(id) => (
          <SuggestedCommandsCard
            sessionId={id()}
            kind={props.kind}
            cellId={props.cellId}
            projectSlug={props.projectSlug}
            worktreeId={props.worktreeId}
            belowFind={findOpen()}
            onKeyboardBack={returnKeyboardToNative}
          />
        )}
      </Show>
      <Show when={findOpen()}>
        <PaneFindOverlay
          search={nativeFind}
          onClose={() => {
            setFindOpen(false);
            // Hand the keyboard back to the terminal so typing resumes.
            returnKeyboardToNative();
          }}
        />
      </Show>
      <div
        class="pointer-events-none absolute top-2 right-2 z-20 flex items-center gap-1 rounded-md bg-foreground/95 px-2 py-1 text-[11px] font-medium text-background shadow-[var(--shadow-sm)] transition-opacity duration-150"
        classList={{ "opacity-100": copiedFlash(), "opacity-0": !copiedFlash() }}
        aria-hidden={!copiedFlash()}
      >
        <CopyIcon class="h-3.5 w-3.5" />
        <span>Copied</span>
      </div>
      {errorMsg() ? (
        <div class="border-t border-destructive/40 bg-destructive/10 px-2 py-1 text-[11px] text-destructive">
          {errorMsg()}
        </div>
      ) : null}
      <Show when={waking()}>
        {(wake) => (
          <div
            class="pane-waking absolute inset-0 z-10 flex select-none items-center justify-center bg-background"
            role="status"
            aria-live="polite"
          >
            <RaumCobweb class="pane-waking__web pointer-events-none absolute top-0 left-0 h-28 w-28 max-h-[70%] text-foreground-subtle" />
            <div class="flex flex-col items-center gap-1 px-4 text-center">
              <span class="font-mono text-sm font-medium text-foreground">
                {wake().longAway ? "Been a while since you were here." : "Waking this session…"}
              </span>
              <span class="font-mono text-[11px] text-muted-foreground">
                {wake().longAway
                  ? "Dusting off the conversation where you left it…"
                  : "Picking the conversation back up…"}
              </span>
            </div>
          </div>
        )}
      </Show>
      {/* tmux did not answer an attach in time (`tmuxStalled`). Quiet, no exit
          code and no Relaunch: the session may be running. Opaque, so the
          grid cuts it out of its view. */}
      <Show when={tmuxStalled()}>
        <div
          class="absolute inset-0 z-10 flex flex-col items-center justify-center gap-2 bg-background px-4 text-center"
          role="status"
          aria-live="polite"
          data-testid="tmux-stalled"
        >
          <span class="select-none font-mono text-sm text-foreground">tmux is not responding</span>
          <span class="select-none font-mono text-[11px] text-muted-foreground">
            {tmuxStalled() === "spawn"
              ? "If tmux started the session after all, it shows in the dock."
              : "The session may still be running; nothing was closed."}
          </span>
          <button
            type="button"
            class="rounded border border-border bg-surface-2 px-3 py-1 font-mono text-xs text-foreground hover:bg-surface-3"
            onClick={retryStalled}
          >
            Retry
          </button>
        </div>
      </Show>
      {/* The grid could not build this session's terminal and retries
          (contract 9, `terminal-surface`); the body would be blank. Gone once
          it is built, or when the pane is parked or closed. Opaque, so the
          grid cuts it out of its view. */}
      <Show when={nativeSurfaceFailure(sessionId())}>
        {(failure) => (
          <div
            class="absolute inset-0 z-10 flex select-none items-center justify-center bg-background px-4"
            role="status"
            aria-live="polite"
            data-testid="terminal-surface-failure"
          >
            <span class="text-center font-mono text-[11px] text-muted-foreground">
              {SURFACE_FAILURE_TEXT[failure().reason]}
            </span>
          </div>
        )}
      </Show>
      <Show when={bridgeRecoveryUiState() !== "lost" && exitState()}>
        {(exit) => {
          const summary = () => summarizeExitCode(exit().code);
          return (
            <div class="absolute inset-0 z-10 flex flex-col items-center justify-center gap-3 bg-scrim">
              <div class="flex flex-col items-center gap-1">
                <span
                  class="select-none font-mono text-sm font-medium"
                  classList={{
                    "text-foreground": summary().clean,
                    "text-destructive": !summary().clean,
                  }}
                >
                  {summary().label}
                </span>
                {/* Raw code kept for users who want the exact number. */}
                <span class="select-none font-mono text-[11px] text-muted-foreground">
                  exit code {exit().code}
                </span>
              </div>
              <div class="flex items-center gap-2">
                {/* Harnesses resume their conversation via `--resume`; shells
                    relaunch a fresh process in place. Both live OUTSIDE the
                    harness-only gate so a crashed shell can recover too. */}
                <Show
                  when={isHarnessKind(props.kind)}
                  fallback={
                    <button
                      type="button"
                      class="rounded border border-border bg-surface-2 px-3 py-1 font-mono text-xs text-foreground hover:bg-surface-3"
                      onClick={() => relaunchShellRef?.()}
                    >
                      Relaunch
                    </button>
                  }
                >
                  <button
                    type="button"
                    class="rounded border border-border bg-surface-2 px-3 py-1 font-mono text-xs text-foreground hover:bg-surface-3 disabled:opacity-50"
                    disabled={respawningDead()}
                    onClick={() => recoverDeadPaneRef?.()}
                  >
                    {respawningDead() ? "Recovering…" : "Recover"}
                  </button>
                </Show>
                <button
                  type="button"
                  class="rounded border border-border bg-surface-2 px-3 py-1 font-mono text-xs text-muted-foreground hover:bg-surface-3"
                  onClick={() => props.onRequestClose?.()}
                >
                  Close
                </button>
              </div>
            </div>
          );
        }}
      </Show>
      <Show when={bridgeRecoveryUiState() === "reconnecting"}>
        <div class="pointer-events-none absolute right-2 top-2 z-10 select-none rounded border border-border bg-surface-2/90 px-2 py-1 font-mono text-[11px] text-muted-foreground">
          Reconnecting… ({bridgeRecoveryAttempts()}/{MAX_BRIDGE_RECOVERY_ATTEMPTS})
        </div>
      </Show>
      <Show when={bridgeRecoveryUiState() === "lost"}>
        <div class="absolute inset-0 z-10 flex flex-col items-center justify-center gap-3 bg-scrim">
          <span class="select-none font-mono text-sm text-muted-foreground">Connection lost</span>
          <div class="flex items-center gap-2">
            <button
              type="button"
              class="rounded border border-border bg-surface-2 px-3 py-1 font-mono text-xs text-foreground hover:bg-surface-3"
              onClick={() => manualReconnectRef?.()}
            >
              Reconnect
            </button>
            <button
              type="button"
              class="rounded border border-border bg-surface-2 px-3 py-1 font-mono text-xs text-muted-foreground hover:bg-surface-3"
              onClick={() => props.onRequestClose?.()}
            >
              Close
            </button>
          </div>
        </div>
      </Show>
      <Show when={contextMenu()}>
        {(pos) => (
          <>
            {/* Full-pane backdrop: a click/right-click anywhere dismisses. It
                carries a just-visible tint, so the native grid takes it for a
                web overlay (a veil) and lets those clicks through to it
                instead of to the terminal. The mousedown's default is
                prevented so the browser does not move focus after the
                dismissal handed it to the terminal. */}
            <div
              class="absolute inset-0 z-40"
              style={{ "background-color": "rgba(0, 0, 0, 0.02)" }}
              data-testid="pane-context-backdrop"
              onMouseDown={(e) => {
                e.preventDefault();
                closeContextMenu(true);
              }}
              onContextMenu={(e) => {
                e.preventDefault();
                closeContextMenu(true);
              }}
            />
            <div
              class="floating-surface absolute z-50 min-w-[10rem] rounded-lg border border-border-subtle bg-popover p-1 text-popover-foreground shadow-[var(--shadow-md)]"
              style={{ left: `${pos().x}px`, top: `${pos().y}px` }}
              ref={(el) => {
                // Clamp into the pane once laid out so the menu never
                // overflows the right/bottom edge.
                queueMicrotask(() => {
                  const parent = el.offsetParent;
                  if (!(parent instanceof HTMLElement)) return;
                  const maxX = parent.clientWidth - el.offsetWidth - 4;
                  const maxY = parent.clientHeight - el.offsetHeight - 4;
                  el.style.left = `${Math.max(4, Math.min(pos().x, maxX))}px`;
                  el.style.top = `${Math.max(4, Math.min(pos().y, maxY))}px`;
                });
              }}
              onMouseDown={(e) => e.stopPropagation()}
            >
              <Show when={contextMenuLink()}>
                {(uri) => (
                  <>
                    <button
                      type="button"
                      class={menuItemClass}
                      onClick={() => runMenuAction(() => openLink(uri()))}
                    >
                      Open Link
                    </button>
                    <div class="my-1 h-px bg-border-subtle" />
                  </>
                )}
              </Show>
              <button
                type="button"
                class={`${menuItemClass} disabled:pointer-events-none disabled:opacity-40`}
                disabled={!contextMenuSelection()}
                onClick={() => runMenuAction(copySelection)}
              >
                Copy
              </button>
              <button type="button" class={menuItemClass} onClick={() => runMenuAction(paste)}>
                Paste
              </button>
              <button type="button" class={menuItemClass} onClick={() => runMenuAction(copyAll)}>
                Copy All
              </button>
              <Show when={isHarnessKind(props.kind)}>
                <button
                  type="button"
                  class={menuItemClass}
                  title="Copy a reference you can paste into another agent so it can read or message this session"
                  onClick={() => runMenuAction(copyReference)}
                >
                  Copy Session Reference
                </button>
              </Show>
              <button type="button" class={menuItemClass} onClick={() => runMenuAction(selectAll)}>
                Select All
              </button>
              <button
                type="button"
                class={menuItemClass}
                onClick={() => runMenuAction(scrollToTop)}
              >
                Scroll to Top
              </button>
              <div class="my-1 h-px bg-border-subtle" />
              <button
                type="button"
                class={menuItemClass}
                onClick={() => runMenuAction(openFind, true)}
              >
                Find…
              </button>
              <button type="button" class={menuItemClass} onClick={() => runMenuAction(clear)}>
                Clear
              </button>
              <Show when={sessionId()}>
                {(id) => (
                  <button
                    type="button"
                    class={menuItemClass}
                    title="Attach your own terminal app to this session (a second view of the same session)"
                    onClick={() => runMenuAction(() => openInTerminalApp(id()))}
                  >
                    Open in Terminal App
                  </button>
                )}
              </Show>
            </div>
          </>
        )}
      </Show>
    </div>
  );
};
