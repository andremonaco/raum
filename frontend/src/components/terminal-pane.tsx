/**
 * §4.1–§4.6 — `<TerminalPane>`.
 *
 * Owns a single xterm.js `Terminal` instance for the pane's lifetime:
 *   - §4.1 wired to the `terminal_spawn` Tauri command via a `Channel<Uint8Array>`;
 *          raw bytes written straight into `term.write(...)`. Scrollback capped
 *          at 10 000 lines.
 *   - §4.2 rendered by Wraith's WebGPU compositor (`wraithterm/xterm`): one
 *          shared pipeline and glyph atlas for all panes, no per-pane WebGL
 *          context. Where WebGPU is unavailable it falls back to xterm's DOM
 *          renderer by itself.
 *   - §4.4 fit addon → `terminal_resize(sessionId, cols, rows)` on every resize.
 *   - §4.5 per-keystroke `terminal_send_keys(sessionId, keys)`.
 *   - §4.6 `borderColor` prop applied to the pane chrome via a Solid signal;
 *          prop updates never re-init xterm.
 *
 * The pane also registers itself in the terminal registry (§4.7) so the global
 * search panel can iterate every live buffer.
 */

import {
  Component,
  For,
  Show,
  createEffect,
  createSignal,
  createUniqueId,
  on,
  onCleanup,
  onMount,
} from "solid-js";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { IDisposable } from "@xterm/xterm";
// Wraith's xterm.js-6-compatible `Terminal`: xterm's parser and buffer with a
// Rust/Wasm WebGPU compositor in place of xterm's own renderers. Addons and
// the `@xterm/xterm` types keep working against it unchanged.
import { Terminal } from "wraithterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { SerializeAddon } from "@xterm/addon-serialize";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { openUrl } from "@tauri-apps/plugin-opener";
import "wraithterm/css/xterm.css";

import type { AgentKind } from "../lib/agentKind";
import {
  applyAgentStateToTerminal,
  isHarnessKind,
  markOutput,
  terminalStore,
} from "../stores/terminalStore";
import { RaumCobweb } from "./icons/raum-cobweb";
import { copySessionReference } from "../lib/sessionReference";
import { type AgentState, seedAcknowledged, updateSessionState } from "../stores/agentStore";
import { isTabAlive, isTabPendingReset } from "../stores/runtimeLayoutStore";
import { type AttachPriority, acquireAttachSlot } from "../lib/attachScheduler";
import { markBoot, registerPersistedPane, settlePersistedPane } from "../lib/bootTiming";
import { awaitSessionReady } from "../lib/rehydrateGate";
import { isMacPlatform, naturalEditingKeys } from "../lib/naturalEditingKeys";
import {
  registerTerminal,
  unregisterTerminal,
  type TerminalBufferKind,
} from "../lib/terminalRegistry";
import { dropTargetPaneId } from "../lib/fileDrop";
import { observeGridRootClass } from "../lib/gridResizeClass";
import { SCROLLBACK_LOAD_CHUNK, SCROLLBACK_MAX, scrollbackForKind } from "../lib/scrollbackConfig";
import {
  cancelTerminalSnapshotPersist,
  loadTerminalSnapshotBytes,
  scheduleTerminalSnapshotPersist,
} from "../lib/terminalSnapshotPersistence";
import {
  isForcedResizeReason,
  isViewportAtBottom,
  shouldAutoStickToBottomOnResize,
  terminalResizeScheduleDelay,
  type ResizeReason,
} from "../lib/terminalResize";
import { createXtermWritePump } from "../lib/xtermWritePump";
import {
  findOlderLines,
  findSplicePoint,
  renderRecoveryPayload,
  SPLICE_TAIL_LINES,
} from "../lib/tmuxBackfill";
import {
  getXtermOptions,
  nudgeTerminalFontSize,
  resetTerminalFontSize,
  terminalFontSize,
} from "../lib/xtermConfig";
import { getCurrentXtermTheme, subscribeThemeChange } from "../lib/theme/themeController";
import { FALLBACK_XTERM_THEME } from "../lib/theme/toXtermTheme";
import { ChevronDownIcon, CopyIcon } from "./icons";
import { PaneFindOverlay } from "./terminal-grid/pane-find-overlay";
// CONTRACT C — read-only broadcast membership, created by the FLEET lane. Imported
// by exact name even though the module may not exist until that lane lands.
import { isBroadcastActive, isBroadcastMember, broadcastMemberIds } from "../lib/broadcastStore";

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
  /** Hex string like `#ff00aa` (§4.6). Prop changes only update the border. */
  borderColor?: string;
  /** Hidden surfaces stay mounted and streaming, but skip renderer promotion and resizes. */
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
  /** Optional one-shot model + effort override forwarded to `terminal_spawn`
   *  on first spawn. Used by the cross-harness review picker; ignored on
   *  reattach. */
  modelOverride?: { model: string; effort?: string };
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

/**
 * Wraith brings WebGPU up asynchronously and, when it cannot (no WebGPU, a
 * CSP without `'wasm-unsafe-eval'`, a device error), silently keeps xterm's
 * DOM renderer — which works but is several times slower. Record which one
 * this launch got, once, in the daily log so a fallback is never invisible.
 */
let rendererReported = false;
function reportRendererOnce(term: Terminal): void {
  if (rendererReported) return;
  const ready = (term as { webgpuReady?: Promise<boolean> }).webgpuReady;
  if (!ready) return;
  rendererReported = true;
  void ready
    .then((webgpu) => {
      const reason = term.rendererFallbackReason;
      if (!webgpu) console.warn("[TerminalPane] WebGPU unavailable, using DOM renderer:", reason);
      return invoke("webview_wake_report", {
        phase: webgpu ? "renderer:webgpu" : `renderer:dom-fallback (${reason ?? "unknown"})`,
        ms: 0,
      });
    })
    .catch(() => {});
}

interface SpawnArgs {
  project_slug?: string;
  worktree_id?: string;
  kind: AgentKind;
  cwd?: string;
  /** Measured xterm cols/rows so the harness boots at the real size. */
  cols?: number;
  rows?: number;
  /** Optional initial prompt appended to the harness launch command (cross-
   *  harness review feature). Backend ignores when undefined. */
  initial_prompt?: string;
  /** Optional one-shot model + effort override (cross-harness review picker).
   *  Backend ignores when undefined; user-pinned conflicting flags in
   *  `extra_flags` win. */
  model_override?: { model: string; effort?: string };
}

/** Spawn gate: below these dims the host isn't laid out yet and fit returns junk. */
const MIN_SPAWN_COLS = 20;
const MIN_SPAWN_ROWS = 5;
/** Reattach can tolerate much smaller panes because the harness already exists. */
const MIN_REATTACH_COLS = 8;
const MIN_REATTACH_ROWS = 2;

/** Upper bound before we give up waiting for `document.fonts.ready`. */
const FONTS_READY_TIMEOUT_MS = 120;

/**
 * Initial-spawn stable-size gate. The harness boots at whatever cols/rows
 * the host element measures at the moment of spawn — and once a TUI like
 * Ink (Claude Code) emits hard-wrapped text at width N, that text stays at
 * width N in xterm scrollback forever (xterm cannot reflow hard newlines).
 * If the user launches the app and then maximises the window inside the
 * first second, naively spawning on `fontsReady` lands the harness at the
 * pre-maximise (small) cols. So we delay the first spawn/reattach until
 * the host has held a constant size for `STABLE_SPAWN_QUIET_MS`, capped at
 * `STABLE_SPAWN_HARD_CAP_MS` so a never-settling layout can't deadlock.
 */
const STABLE_SPAWN_QUIET_MS = 150;
const STABLE_SPAWN_HARD_CAP_MS = 500;

/** Duration the "Copied" flash stays visible after an auto-copy (ms). */
const COPY_FLASH_MS = 900;

const MAX_BRIDGE_RECOVERY_ATTEMPTS = 3;
const BRIDGE_RECOVERY_RETRY_MS = 500;
const REATTACH_IN_FLIGHT_RETRY_MS = 250;
const MAX_REATTACH_IN_FLIGHT_RETRIES = 20;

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

interface HistoryOverlayState {
  lines: string[];
  highlightRow: number | null;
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

interface TerminalSelfHealEventDetail {
  cellId?: string;
  tabId?: string;
  sessionId?: string;
}

type ReconnectHistoryStatus =
  | "live-bridge"
  | "provider-replay"
  | "deferred-provider-replay"
  | "unavailable";

interface ReconnectResult {
  sessionId: string;
  historyStatus: ReconnectHistoryStatus;
  replacedSessionId?: string;
  message?: string;
  /** True only on the `"unavailable"` path when the session still carries a
   *  tracked harness row (the conversation could be recovered later via the
   *  Recover overlay) but this attempt could not bring it back right now. The
   *  backend omits this field when false (Contract 3). When set we surface the
   *  Recover overlay + replay the disk snapshot rather than abandoning the
   *  `harness_session_id` by spawning a fresh empty chat. */
  recoverable?: boolean;
}

export const TerminalPane: Component<TerminalPaneProps> = (props) => {
  const fallbackPaneId = createUniqueId();
  const paneId = props.surfaceKey ?? fallbackPaneId;
  let host: HTMLDivElement | undefined;
  let historyViewport: HTMLDivElement | undefined;

  // Exit overlay state: set when the backend reports the process exited naturally.
  const [exitState, setExitState] = createSignal<{ code: number } | null>(null);
  // Bridge-loss recovery UX. `"reconnecting"` is shown during the
  // 3-attempt retry window after `terminal:bridge-lost`; `"lost"` is the
  // persistent banner shown once retries are exhausted, exposing a
  // manual Reconnect button. Reset to `"idle"` on the first chunk
  // through the data channel after a successful reattach.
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
  let unlistenProcessExited: UnlistenFn | null = null;
  let unlistenBridgeLost: UnlistenFn | null = null;

  // §4.6 — Solid signal for the border so prop changes don't re-init xterm.
  // The effect below keeps the signal in sync with `props.borderColor`; the
  // xterm.js instance is untouched because the border is applied to the
  // outer chrome, not the xterm host element.
  const [borderColor, setBorderColor] = createSignal<string>(props.borderColor ?? "transparent");
  createEffect(() => {
    setBorderColor(props.borderColor ?? "transparent");
  });

  const [sessionId, setSessionIdSignal] = createSignal<string | null>(props.sessionId ?? null);
  // Every session id this pane has ever registered a snapshot source under.
  // A pane's id rotates over its lifetime (provider-replace / self-heal /
  // recover mint a fresh server id), and `scheduleTerminalSnapshotPersist`
  // keys the live `sources` map by whatever id was current at frame time. The
  // debounce-fire path never deletes that entry, so after a rotation A->B the
  // map holds BOTH A and B pointing at the same live term/addon. We track every
  // registered id here so onCleanup can cancel ALL of them (not just the current
  // one) before `term.dispose()` — otherwise the quit-flush would serialize the
  // disposed terminal under the dead id A. We also cancel the OLD id the instant
  // the session rotates so a stale source never lingers past the rotation.
  const registeredSnapshotIds = new Set<string>();
  // Wrap the session-id setter so a rotation prunes the snapshot source/timer
  // for the id we're leaving (its content is captured under the new id from the
  // next frame on). cancelTerminalSnapshotPersist is a no-op for ids with no
  // tracked source, so calling it on every rotation is safe.
  const setSessionId = (next: string | null): string | null => {
    const prev = sessionId();
    if (prev && prev !== next && registeredSnapshotIds.has(prev)) {
      cancelTerminalSnapshotPersist(prev);
      registeredSnapshotIds.delete(prev);
    }
    return setSessionIdSignal(next);
  };
  const [errorMsg, setErrorMsg] = createSignal<string | null>(null);
  const [copiedFlash, setCopiedFlash] = createSignal<boolean>(false);
  const [isScrolledUp, setIsScrolledUp] = createSignal<boolean>(false);
  const [historyOverlay, setHistoryOverlay] = createSignal<HistoryOverlayState | null>(null);
  // In-pane find box (⌘F while this pane's terminal is focused). The box drives
  // the loaded SearchAddon directly; the global cross-pane dock is suppressed
  // for the keystroke while a terminal has focus (see the ⌘F handler in onMount).
  const [findOpen, setFindOpen] = createSignal<boolean>(false);
  // Search addon exposed reactively so the find overlay (mounted in JSX) can bind
  // to it once xterm finishes initialising. Mirrors the `search` ref below.
  const [searchAddon, setSearchAddon] = createSignal<SearchAddon | null>(null);
  // Right-click menu anchored at the click point. `null` when closed.
  const [contextMenu, setContextMenu] = createSignal<{ x: number; y: number } | null>(null);
  // The URL under the cursor at right-click time, if the pointer was over a
  // detected web link; drives the menu's "Open Link" item.
  const [contextMenuLink, setContextMenuLink] = createSignal<string | null>(null);

  let term: Terminal | null = null;
  let fit: FitAddon | null = null;
  let search: SearchAddon | null = null;
  let serializeAddon: SerializeAddon | null = null;
  let webLinks: WebLinksAddon | null = null;
  // URL currently under the pointer (tracked by the web-links hover callback)
  // so the right-click menu can offer "Open Link". Plain mutable ref — read once
  // at context-menu time, never reactive.
  let hoveredLink: string | null = null;
  const setHoveredLink = (uri: string | null): void => {
    hoveredLink = uri;
  };
  let resizeObserver: ResizeObserver | null = null;
  let resizeTimer: ReturnType<typeof setTimeout> | null = null;
  let copyFlashTimer: ReturnType<typeof setTimeout> | null = null;
  let resizeRepinTimer: ReturnType<typeof setTimeout> | null = null;
  let scrollDisposable: IDisposable | null = null;
  let resizeRepinDisposable: IDisposable | null = null;
  let unsubscribeTheme: (() => void) | null = null;
  let resizeRepinRaf: number | null = null;
  // Observes the grid root's `.is-resizing` class so we can force one final
  // resize flush when an interactive divider/pane drag ends. During the drag
  // itself the latest-wins resize pump below still sends throttled updates,
  // keeping tmux, the PTY, and xterm's fitted geometry close enough that TUI
  // redraws remain live and correctly wrapped.
  let stopGridClassObserver: (() => void) | null = null;
  // Removes the surface frame's `transitionend` listener (layout-motion
  // resize commit — see where it is installed).
  let stopLayoutMotionCommit: (() => void) | null = null;
  // Whether an interactive drag saw at least one ResizeObserver tick. The
  // MutationObserver uses this as a cheap "final flush owed" flag because the
  // last pointerup style mutation and the last ResizeObserver callback do not
  // have a guaranteed ordering across WebKit/Chromium.
  let resizePendingFromDrag = false;
  let requestVisibleResize: ((reason: ResizeReason) => void) | null = null;
  let bridgeRecoveryInFlight = false;
  // Reactive so the "Reconnecting… (N/3)" overlay can show the count
  // live; underlying mutation still uses the setter from inside the
  // closure-style retry handlers below.
  const [bridgeRecoveryAttempts, setBridgeRecoveryAttempts] = createSignal<number>(0);
  let bridgeRecoveryTimer: ReturnType<typeof setTimeout> | null = null;
  // Refs populated inside `onMount` so the JSX overlay can call into
  // the recovery handlers (which need closures over `term`, `fit`, and
  // the data `channel`). The JSX doesn't render the buttons until the
  // overlay is shown, by which point onMount has run and the refs are
  // set. Ref-pattern is the smallest change that keeps the existing
  // closure structure intact.
  let recoverDeadPaneRef: (() => void) | null = null;
  let manualReconnectRef: (() => void) | null = null;
  // Relaunch a crashed SHELL pane in place (Task 6): kills the dead session and
  // spawns a fresh one on the same surface. Populated in `onMount`; only wired
  // up for non-harness kinds (harnesses use `recoverDeadPaneRef` / `--resume`).
  let relaunchShellRef: (() => void) | null = null;
  // Right-click menu action handlers, populated in `onMount` (they close over
  // the live `term` / addon refs). The JSX menu reads them through this ref.
  let contextActionsRef: {
    copySelection: () => Promise<void> | void;
    copyAll: () => Promise<void> | void;
    copySessionReference: () => Promise<void> | void;
    paste: () => Promise<void> | void;
    selectAll: () => void;
    clear: () => void;
    scrollToTop: () => void;
    openFind: () => void;
    openLink: (uri: string) => void;
  } | null = null;
  let reattachInFlightTimer: ReturnType<typeof setTimeout> | null = null;
  let outputPump: ReturnType<typeof createXtermWritePump> | null = null;
  // Teardown for an in-flight rehydrate-ready gate (Contract 2). Set inside
  // `awaitRehydrateReady` while the gate is pending; cleared once it settles.
  // onCleanup invokes it so an unmount mid-gate stops the 100 ms poll, drops the
  // `"rehydrate:complete"` listener immediately, and prevents the post-gate
  // `decideInitialSurface()` from running against a disposed terminal.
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

  // Tier 2 — tmux-history backfill for regular shell panes. tmux's attached
  // client can drop into redraw-compression mode when raum's drain pipeline
  // falls behind, swallowing intermediate lines from xterm's scrollback
  // even though tmux itself retains them. After every burst goes quiet for
  // BACKFILL_QUIET_MS the pane snapshots its xterm tail, asks the backend
  // for tmux's full plain-text capture, splices them, and appends any
  // missing lines with a visible marker.
  //
  // Skipped for harness panes (Claude Code / Codex / OpenCode) — they live
  // in alt-screen and their scrollback uses a separate snapshot path;
  // injecting raw bytes there would corrupt the alt-screen view.
  //
  // The watermark tracks the last `missingLines.length` we recovered for
  // *this* session so a recovery-of-a-recovery doesn't double-print: the
  // recovered marker + body is itself part of the xterm tail on the next
  // quiet window, which the splice algorithm matches against, so we only
  // ever append truly new content.
  const BACKFILL_QUIET_MS = 500;
  let backfillTimer: ReturnType<typeof setTimeout> | null = null;
  let backfillInFlight = false;
  let backfillEverFired = false;
  let backfillSessionId: string | null = null;
  /** Wall-clock ms of the last parsed frame, used by the single self-
   *  rescheduling quiet timer below instead of a per-frame timer reset. */
  let backfillLastOutputAt = 0;
  const cancelBackfill = (): void => {
    if (backfillTimer !== null) {
      clearTimeout(backfillTimer);
      backfillTimer = null;
    }
  };
  const runBackfillRecovery = async (id: string): Promise<void> => {
    backfillInFlight = true;
    try {
      const target = term;
      const pump = outputPump;
      if (!target || !pump) return;
      // Re-check alt-screen at run time: the schedule-time check can go
      // stale during the quiet window (user opened vim/less between the
      // last frame and the timer firing). Injecting recovery bytes into
      // an alt-screen pane would corrupt the TUI frame.
      if (target.buffer.active.type === "alternate") return;
      // Pin the channel generation now: if a reattach/self-heal rotates
      // the output channel while the capture invoke is in flight, the
      // pump discards this payload instead of splicing a stale tail into
      // the freshly repainted buffer.
      const generation = pump.generation();
      // Snapshot the bottom of xterm's normal buffer. The buffer's
      // `length` includes scrollback; reading from
      // `length - SPLICE_TAIL_LINES` walks the most recent rows.
      const buffer = target.buffer.normal;
      const total = buffer.length;
      if (total === 0) return;
      const start = Math.max(0, total - SPLICE_TAIL_LINES);
      const tail: string[] = [];
      for (let row = start; row < total; row += 1) {
        tail.push(buffer.getLine(row)?.translateToString(true) ?? "");
      }
      type PaneTextHit = { sessionId: string; normal: string; alternate: string | null };
      let hits: PaneTextHit[];
      try {
        hits = await invoke<PaneTextHit[]>("terminal_capture_text", {
          sessionIds: [id],
        });
      } catch {
        return;
      }
      // If the pane was reattached / replaced while we were waiting on the
      // capture, drop the result on the floor.
      if (id !== sessionId()) return;
      const hit = hits.find((h) => h.sessionId === id);
      if (!hit) return;
      // tmux's `capture-pane -p` uses `\n` between rows; `normal` is the
      // full normal-buffer history regardless of whether the pane is
      // currently on alt-screen.
      const tmuxLines = hit.normal.split("\n");
      const result = findSplicePoint(tail, tmuxLines);
      if (result.missingCount === 0) return;
      const payload = renderRecoveryPayload(result.missingLines);
      if (payload.length === 0) return;
      // Push through the same write pump so frames stay ordered relative to
      // any live output that just arrived. The generation pinned above lets
      // the pump discard this payload if the channel rotated mid-recovery.
      const encoder = new TextEncoder();
      pump.enqueue(generation, encoder.encode(payload));
    } finally {
      backfillInFlight = false;
    }
  };
  /**
   * Quiet-window timer body. One timer lives at a time and re-arms itself for
   * the remaining quiet time when output arrived after it was armed — so a
   * streaming pane pays a single `setTimeout` per quiet window instead of a
   * clearTimeout+setTimeout pair on every parsed frame.
   */
  const onBackfillQuietTimer = (): void => {
    backfillTimer = null;
    const quietFor = Date.now() - backfillLastOutputAt;
    if (quietFor < BACKFILL_QUIET_MS) {
      backfillTimer = setTimeout(onBackfillQuietTimer, BACKFILL_QUIET_MS - quietFor);
      return;
    }
    if (backfillInFlight) return;
    const currentId = sessionId();
    if (!currentId || currentId !== backfillSessionId) return;
    // Skip the very first quiet window after the pane attaches: tmux's
    // history is the source of truth and would otherwise replay every
    // pre-existing line into xterm on top of what reattach already drew.
    if (!backfillEverFired) {
      backfillEverFired = true;
      return;
    }
    void runBackfillRecovery(currentId);
  };
  const scheduleBackfill = (): void => {
    // Harness panes manage their own scrollback (alt-screen + snapshot
    // store); never inject raw bytes into them.
    if (isHarnessKind(props.kind)) return;
    // Skip while xterm is in alt-screen (the user ran vim/less/htop in the
    // shell pane); tmux's plain capture would mismatch the alt frame.
    if (term?.buffer.active.type === "alternate") return;
    const id = sessionId();
    if (!id) return;
    // Drop the stale timer on session rotation so we never apply a tail
    // from the wrong session.
    if (backfillSessionId !== id) {
      backfillSessionId = id;
      backfillEverFired = false;
      cancelBackfill();
    }
    backfillLastOutputAt = Date.now();
    if (backfillTimer !== null) return;
    backfillTimer = setTimeout(onBackfillQuietTimer, BACKFILL_QUIET_MS);
  };

  // Tier 3 — older history on demand. xterm holds a bounded window
  // (`scrollbackForKind`); tmux keeps the lossless 100k. Scrolling to the top
  // of the window pulls the next `SCROLLBACK_LOAD_CHUNK` lines out of tmux,
  // anchored on xterm's first logical lines, and rebuilds the buffer as
  // older + xterm's own serialized state — so modes, cursor and the recent
  // frames stay exactly what xterm already showed. The pump is paused across
  // the rebuild so no live frame can slip between serialize and reset.
  let olderHistoryInFlight = false;
  let olderHistoryExhaustedFor: string | null = null;
  const xtermHeadLines = (target: Terminal): string[] => {
    const buf = target.buffer.active;
    const head: string[] = [];
    for (let row = 0; row < buf.length && head.length <= SPLICE_TAIL_LINES; row++) {
      const line = buf.getLine(row);
      if (!line) break;
      // tmux `-J` joins hard-wrapped rows into one logical line; mirror that.
      const continued = buf.getLine(row + 1)?.isWrapped === true;
      const text = line.translateToString(!continued);
      if (line.isWrapped && head.length > 0) head[head.length - 1] += text;
      else head.push(text);
    }
    return head;
  };
  const maybeLoadOlderHistory = (): void => {
    const target = term;
    const addon = serializeAddon;
    const pump = outputPump;
    const id = sessionId();
    if (!target || !addon || !pump || !id) return;
    if (olderHistoryInFlight || olderHistoryExhaustedFor === id) return;
    const buf = target.buffer.active;
    if (buf.type === "alternate" || buf.viewportY !== 0) return;
    const window = target.options.scrollback ?? 0;
    if (window >= SCROLLBACK_MAX) return;
    olderHistoryInFlight = true;
    const head = xtermHeadLines(target);
    const prevLength = buf.length;
    void invoke<string | null>("terminal_capture_history", {
      sessionId: id,
      lines: prevLength + SCROLLBACK_LOAD_CHUNK + SPLICE_TAIL_LINES,
    })
      .then((capture) => {
        if (term !== target || sessionId() !== id || capture === null) return;
        const older = findOlderLines(head, capture.split("\n"))?.slice(-SCROLLBACK_LOAD_CHUNK);
        if (!older || older.length === 0) {
          olderHistoryExhaustedFor = id;
          return;
        }
        pump.pause();
        // Queued behind whatever frame xterm is parsing right now; with the
        // pump paused nothing else can follow it.
        target.write("", () => {
          let handedOff = false;
          try {
            const current = addon.serialize();
            target.options.scrollback = Math.min(SCROLLBACK_MAX, window + SCROLLBACK_LOAD_CHUNK);
            target.reset();
            target.write(`${older.join("\r\n")}\r\n${current}`, () => {
              // xterm's old row 0 now sits right after the prepended rows.
              target.scrollToLine(Math.max(0, target.buffer.active.length - prevLength));
              pump.resume();
            });
            handedOff = true;
          } finally {
            if (!handedOff) pump.resume();
          }
        });
      })
      .catch((e) => {
        console.warn("[TerminalPane] terminal_capture_history failed", e);
      })
      .finally(() => {
        olderHistoryInFlight = false;
      });
  };

  // The inverse of `maybeLoadOlderHistory`: every top-scroll grows the window
  // by `SCROLLBACK_LOAD_CHUNK` and nothing ever gave it back, so one deep
  // scroll left a pane holding up to `SCROLLBACK_MAX` rows (~12 bytes a cell,
  // 100+ MB at full size) for the rest of the session. When the pane is hidden
  // with its viewport back at the bottom the reader is done: drop to the
  // resident window. tmux still holds the full history, so scrolling to the
  // top simply pulls it again. A pane left scrolled up keeps its window — the
  // user parked it mid-read.
  const releaseGrownScrollback = (): void => {
    const target = term;
    if (!target || olderHistoryInFlight) return;
    const resident = scrollbackForKind(props.kind);
    if ((target.options.scrollback ?? 0) <= resident) return;
    const buf = target.buffer.active;
    if (buf.type !== "alternate" && buf.viewportY < buf.baseY) return;
    target.options.scrollback = resident;
    olderHistoryExhaustedFor = null;
  };

  const normalBuffer = () => term?.buffer.normal ?? null;
  const hasDetachedHistory = (): boolean => {
    if (!term) return false;
    return term.buffer.active.type === "alternate" && term.buffer.normal.length > 0;
  };
  const openHistoryOverlay = (targetRow: number | null = null): void => {
    const buffer = normalBuffer();
    if (!buffer) return;
    const lines: string[] = [];
    for (let row = 0; row < buffer.length; row++) {
      lines.push(buffer.getLine(row)?.translateToString(true) ?? "");
    }
    if (lines.length === 0) return;
    setHistoryOverlay({ lines, highlightRow: targetRow });
    if (targetRow === null) return;
    requestAnimationFrame(() => {
      const node = historyViewport?.querySelector<HTMLElement>(`[data-history-row="${targetRow}"]`);
      node?.scrollIntoView({ block: "center" });
    });
  };
  const syncScrollState = (): void => {
    setIsScrolledUp(!isViewportAtBottom(term));
  };
  const clearResizeRepin = (): void => {
    if (resizeRepinTimer !== null) {
      clearTimeout(resizeRepinTimer);
      resizeRepinTimer = null;
    }
    if (resizeRepinRaf !== null) {
      cancelAnimationFrame(resizeRepinRaf);
      resizeRepinRaf = null;
    }
    try {
      resizeRepinDisposable?.dispose();
    } catch {
      /* best-effort */
    }
    resizeRepinDisposable = null;
  };
  const scheduleResizeRepin = (waitForWrite: boolean): void => {
    if (!term || !shouldAutoStickToBottomOnResize(props.kind)) return;
    clearResizeRepin();
    const target = term;
    let done = false;
    const repin = (): void => {
      if (done) return;
      done = true;
      clearResizeRepin();
      try {
        target.scrollToBottom();
      } catch {
        /* best-effort */
      }
      if (term === target) syncScrollState();
    };
    resizeRepinRaf = requestAnimationFrame(() => {
      const nestedRaf = requestAnimationFrame(() => {
        resizeRepinRaf = null;
        repin();
      });
      resizeRepinRaf = nestedRaf;
    });
    if (waitForWrite) {
      resizeRepinDisposable = target.onWriteParsed(repin);
      resizeRepinTimer = setTimeout(() => {
        resizeRepinTimer = null;
        repin();
      }, 150);
    }
  };

  // Presentation residency only. This deliberately does NOT read `props.active`
  // in tracked scope: focusing a sibling pane leaves this one's geometry
  // untouched, and re-running here used to force a fit + tmux resize on every
  // focus change (change `instant-view-switching`, design decision 2). `on`
  // runs its callback untracked, so the reads inside stay out of the deps.
  createEffect(
    on(
      () => props.visible !== false,
      (visible) => {
        if (!visible) {
          releaseGrownScrollback();
          return;
        }
        // Geometry re-check: identical dims short-circuit before any fit. Also
        // releases the initial spawn/reattach decision for a pane that mounted
        // hidden (`trySpawn` refuses while `visible === false`).
        requestVisibleResize?.("show");
      },
    ),
  );

  onMount(() => {
    if (!host) return;
    logLifecycle("mount", paneId, props.sessionId ?? null);

    try {
      const terminalOptions = getXtermOptions({
        // App-wide font-zoom level (⌘+ / ⌘- / ⌘0). Read untracked here so the
        // initial construction doesn't subscribe the whole onMount; a
        // dedicated effect below pushes later changes into `term.options`.
        fontSize: terminalFontSize(),
        fontFamily: '"JetBrains Mono", Menlo, "DejaVu Sans Mono", monospace',
        scrollback: scrollbackForKind(props.kind),
        theme: getCurrentXtermTheme() ?? FALLBACK_XTERM_THEME,
      });
      term = new Terminal(terminalOptions);
      // OSC 8 hyperlinks (what Claude Code & co. emit for URLs). Without
      // this xterm falls back to `confirm()` + `window.open()`, both dead
      // in the Tauri webview — a plain click did nothing. Same routing and
      // hover tracking as the WebLinksAddon below.
      term.options.linkHandler = {
        activate: (event, uri) => {
          event.preventDefault();
          void openUrl(uri).catch((e) => {
            console.warn("[TerminalPane] openUrl failed", e);
          });
        },
        hover: (_event, uri) => setHoveredLink(uri),
        leave: () => setHoveredLink(null),
      };
      fit = new FitAddon();
      search = new SearchAddon();
      serializeAddon = new SerializeAddon();
      // Clickable links — route activation through the Tauri opener so URLs
      // open in the OS default browser (the webview itself must never navigate).
      // The `hover`/`leave` callbacks track the URL currently under the pointer
      // so the right-click menu can offer "Open Link" for it.
      webLinks = new WebLinksAddon(
        (event, uri) => {
          event.preventDefault();
          void openUrl(uri).catch((e) => {
            console.warn("[TerminalPane] openUrl failed", e);
          });
        },
        {
          hover: (_event, uri) => setHoveredLink(uri),
          leave: () => setHoveredLink(null),
        },
      );
      term.loadAddon(fit);
      term.loadAddon(search);
      term.loadAddon(serializeAddon);
      term.loadAddon(webLinks);
      // Match modern wcwidth so xterm's cell widths agree with tmux and the
      // harness for wide glyphs, emoji, and box-drawing — otherwise the cursor
      // column drifts and dense TUIs (agent-teams / FleetView) misalign. xterm
      // defaults to Unicode 6; `allowProposedApi` (BASE_TERMINAL_OPTIONS) lets
      // us register the v11 provider. The addon is disposed with the terminal.
      term.loadAddon(new Unicode11Addon());
      term.unicode.activeVersion = "11";
      // Expose the addon to the JSX-mounted find overlay.
      setSearchAddon(search);

      // Shift+Enter newline. xterm.js sends a bare `\r` for both Enter and
      // Shift+Enter, so without re-encoding the harness can't tell them
      // apart and the prompt gets submitted. The byte sequence we send
      // depends on which harness the pane is attached to:
      //
      //   * Codex (Rust + crossterm) → `\x1b[13;2u`. The kitty CSI-u form
      //     for Shift+Enter — codepoint 13 (Enter), modifier 2 (Shift).
      //     crossterm always parses CSI-u regardless of whether kitty
      //     enhancement was negotiated, and the resulting `KeyEvent { code:
      //     Enter, modifiers: SHIFT }` matches Codex's canonical
      //     `shift(KeyCode::Enter)` insert_newline binding. The legacy
      //     ESC+CR (Alt+Enter alias) used to work via codex's
      //     `alt(KeyCode::Enter)` alias but regressed on some versions
      //     (codex-rs#20580); the CSI-u form is the binding Codex actually
      //     considers primary.
      //   * Claude Code / OpenCode (Node TUIs without CSI-u parsers) →
      //     `\x1b\r`. ESC+CR is iTerm2's default Shift+Enter sequence and
      //     the one those harnesses match against.
      //
      // We don't intercept Shift+Tab. xterm.js sends `\x1b[Z` (back-tab),
      // which crossterm decodes to `KeyCode::BackTab` — exactly what Codex
      // binds for plan-mode toggle. Codex does not bind Shift+Tab to
      // newline, so re-encoding it would not produce a newline either way.
      const isMac = isMacPlatform();
      term.attachCustomKeyEventHandler((ev) => {
        if (ev.type !== "keydown") return true;
        // Option/Command + arrows and Backspace: word- and line-wise editing
        // as in a native macOS terminal (see `naturalEditingKeys`).
        const editing = naturalEditingKeys(ev, isMac);
        if (editing !== null) {
          const id = sessionId();
          if (id) {
            void invoke("terminal_send_keys", { sessionId: id, keys: editing }).catch((e) => {
              console.error("[TerminalPane] terminal_send_keys (editing chord) failed", e);
            });
          }
          ev.preventDefault();
          return false;
        }
        if (ev.key === "Enter" && ev.shiftKey && !ev.ctrlKey && !ev.metaKey && !ev.altKey) {
          const id = sessionId();
          if (id) {
            const keys = props.kind === "codex" ? "\x1b[13;2u" : "\x1b\r";
            void invoke("terminal_send_keys", { sessionId: id, keys }).catch((e) => {
              console.error("[TerminalPane] terminal_send_keys (shift+enter) failed", e);
            });
          }
          ev.preventDefault();
          return false;
        }
        return true;
      });

      term.open(host);
      reportRendererOnce(term);

      // Route clipboard pastes through tmux (`paste-buffer -p`) instead of
      // xterm's synthesized bytes. xterm only wraps a paste in bracketed-
      // paste markers when it has seen DECSET 2004 on its own stream — state
      // that goes stale across reloads/reattaches (and that the raw control-
      // mode transport replays but xterm may miss mid-rotation). tmux always
      // knows whether the inner app opted in, so the paste arrives bracketed
      // exactly when it should. Capture phase on the pane host beats xterm's
      // own textarea listener; scoping to the textarea leaves the prompt
      // overlay's inputs untouched.
      //
      // Image-only clipboards (screenshots) carry no text, so a Cmd+V would
      // otherwise reach xterm's own handler, which emits an empty bracketed
      // paste. Instead send Ctrl+V (0x16): every harness (Claude Code, Codex,
      // OpenCode) treats that as "read the image off the OS clipboard
      // yourself", so raum never touches the image bytes.
      const onHostPaste = (ev: ClipboardEvent): void => {
        if (!term || ev.target !== term.textarea) return;
        const id = sessionId();
        if (!id) return;
        ev.preventDefault();
        ev.stopImmediatePropagation();
        const text = ev.clipboardData?.getData("text") ?? "";
        if (text) {
          void invoke("terminal_paste_text", { sessionId: id, text }).catch((e) => {
            console.error("[TerminalPane] terminal_paste_text failed", e);
          });
          return;
        }
        const hasImage = Array.from(ev.clipboardData?.items ?? []).some((it) =>
          it.type.startsWith("image/"),
        );
        if (!hasImage) return;
        void invoke("terminal_send_keys", { sessionId: id, keys: "\x16" }).catch((e) => {
          console.error("[TerminalPane] terminal_send_keys (image paste) failed", e);
        });
      };
      host.addEventListener("paste", onHostPaste, true);
      onCleanup(() => {
        host?.removeEventListener("paste", onHostPaste, true);
      });

      // Track scroll position so the pane can surface a "jump to bottom"
      // button while the viewport is detached from the tail. xterm fires
      // `onScroll` both on user scroll and when new output advances baseY,
      // so this also keeps the button visible when content arrives while
      // the user is reading history.
      scrollDisposable = term.onScroll(() => {
        syncScrollState();
        maybeLoadOlderHistory();
      });

      // Live retheme — when the user picks a different VSCode theme, push
      // the new xterm `ITheme` into this instance without recreating it.
      // xterm.js `term.options.theme = ...` triggers an internal repaint that
      // preserves the scroll position and the PTY connection.
      unsubscribeTheme = subscribeThemeChange((next) => {
        if (!term) return;
        term.options.theme = next.xterm;
      });

      // Live font-zoom — push the app-wide font size into this instance when the
      // user hits ⌘+ / ⌘- / ⌘0 in any pane, then refit so cols/rows + the tmux
      // PTY track the new metrics. `on(..., { defer: true })` skips the first
      // run (the terminal was just constructed at the current size) AND keeps
      // the resize pump's own reads (`props.visible`, `props.kind`) out of this
      // effect's dependencies — otherwise every hide/show re-ran the zoom
      // effect and forced a resize.
      createEffect(
        on(
          terminalFontSize,
          (size) => {
            if (!term) return;
            term.options.fontSize = size;
            // Route through the shared resize pump (fit + throttled
            // terminal_resize). `requestVisibleResize` is assigned later in
            // onMount; by the time a zoom change fires it is always set.
            requestVisibleResize?.("font");
          },
          { defer: true },
        ),
      );
    } catch (err) {
      // jsdom lacks `matchMedia` and a real canvas context, so xterm.js
      // can't fully initialize during unit tests. Swallow the error so the
      // host page keeps rendering; real browsers (Tauri webview) succeed.
      console.warn("[TerminalPane] xterm.js init failed", err);
      setErrorMsg(String(err));
      return;
    }

    // Subscribe to process-exit events from the backend monitor task. When the
    // shell/harness exits naturally (Ctrl-D / Ctrl-C) we show the blur overlay
    // instead of auto-closing the pane.
    void (async () => {
      unlistenProcessExited = await listen<{ sessionId: string; exitCode: number }>(
        "terminal:process-exited",
        (ev) => {
          const id = sessionId();
          if (id && ev.payload.sessionId === id) {
            setExitState({ code: ev.payload.exitCode });
          }
        },
      );
    })();

    // §4.1 — raw byte channel. Each backend bridge gets its own Tauri Channel.
    // Reusing one Channel across bridge lifetimes looks convenient, but it
    // leaves reconnect/self-heal paths vulnerable to stale callbacks and
    // WebView-side channel bookkeeping after the old tmux client is torn down.
    // A generation check lets late bytes from an older bridge fall on the
    // floor without corrupting the freshly reattached xterm.
    //
    // NB: Tauri v2 delivers `InvokeResponseBody::Raw` to the webview as an
    // `ArrayBuffer` (small payloads via eval of `new Uint8Array(...).buffer`,
    // large payloads via fetch → `Response.arrayBuffer()`). xterm.js `write`
    // accepts `string | Uint8Array`, not ArrayBuffer, so we always wrap here.
    const pump = createXtermWritePump({
      getTerminal: () => term,
      onWriteParsed: () => {
        const id = sessionId();
        const target = term;
        const addon = serializeAddon;
        if (!id || !target || !addon) return;
        markOutput(id);
        // Every parsed frame restarts the per-pane 500 ms quiet timer
        // that drives tmux-history backfill. Cheap (just a setTimeout
        // reset); the heavy work only fires once output goes quiet.
        scheduleBackfill();
        // Persist a snapshot on every parsed frame (debounced). For alt-screen
        // panes (Codex / OpenCode defaults, fullscreen Claude) the persistence
        // helper excludes the live alt buffer and serializes the durable
        // normal-buffer scrollback that sits behind it — that's the content
        // worth recovering when a provider `--resume` is impossible after a
        // reboot. The alt frame itself is never persisted (it repaints from
        // source on SIGWINCH and would corrupt a normal-mode replay).
        registeredSnapshotIds.add(id);
        scheduleTerminalSnapshotPersist(id, { term: target, addon });
      },
      onWarn: (queuedFrames) => {
        if (!import.meta.env.DEV) return;
        console.warn("[TerminalPane] output write queue is backing up", {
          paneId,
          sessionId: sessionId(),
          queuedFrames,
        });
      },
    });
    outputPump = pump;

    const makeOutputChannel = (
      generation: number,
    ): Channel<ArrayBuffer | Uint8Array | number[]> => {
      const next = new Channel<ArrayBuffer | Uint8Array | number[]>();
      next.onmessage = (data) => {
        if (generation !== pump.generation()) return;
        try {
          let bytes: Uint8Array;
          if (data instanceof Uint8Array) {
            bytes = data;
          } else if (data instanceof ArrayBuffer) {
            bytes = new Uint8Array(data);
          } else if (Array.isArray(data)) {
            bytes = Uint8Array.from(data);
          } else {
            // Tauri's large-payload fetch path hands back a Response-like object
            // whose body needs to be read. Guard anyway so we don't silently drop.
            console.warn("[TerminalPane] unexpected channel payload", data);
            return;
          }
          pump.enqueue(generation, bytes);
        } catch (err) {
          console.error("[TerminalPane] channel payload handling failed", err);
        }
      };
      return next;
    };
    let channel = makeOutputChannel(pump.generation());
    const rotateOutputChannel = (resetOnFirstOutput: boolean): typeof channel => {
      const generation = pump.rotate(resetOnFirstOutput);
      channel = makeOutputChannel(generation);
      return channel;
    };
    // Replay the persisted disk snapshot under the live viewport. The bytes are
    // pinned to the generation live at call time, so a concurrent channel
    // rotation discards this stale replay (the pump drops a stale-generation
    // enqueue) instead of corrupting a freshly-reset buffer. Callers that need a
    // STRICT ordering guarantee against a subsequent fresh spawn on the same
    // generation (the reboot not-recoverable path) await the bytes inline and
    // enqueue before releasing the spawn gate rather than going through this
    // fire-and-forget helper.
    const writeLocalSnapshotFallback = (targetSessionId: string): void => {
      const generation = pump.generation();
      void loadTerminalSnapshotBytes(targetSessionId)
        .then((snapshot) => {
          if (!snapshot) return;
          pump.enqueue(generation, snapshot);
        })
        .catch((err) => {
          if (import.meta.env.DEV) {
            console.warn("[TerminalPane] snapshot fallback load failed", {
              targetSessionId,
              err,
            });
          }
        });
    };
    // Boundary sequence written between the replayed disk snapshot and the live
    // viewport paint: home the cursor (ESC[H) then erase from the cursor to the
    // end of the display (ESC[J / ESC[0J). The snapshot fills xterm's scrollback
    // + viewport; the control-mode reattach replay (`capture-pane`) is raw text
    // that paints from the current cursor with NO leading positioning and NO
    // per-line erase, so without this:
    //   - the live viewport would be appended BELOW the snapshot's own viewport
    //     rows and double-paint the last screen (fixed by homing), and
    //   - where a live line is shorter than the snapshot line beneath it, stale
    //     snapshot characters would remain at the line tail (ghost characters),
    //     because the live paint only overwrites up to each live line's length.
    // Homing + erase-below clears the viewport region (the snapshot's last
    // screen) so the live capture owns a clean viewport, while the older
    // scrollback the snapshot pushed up stays preserved above it (ED does not
    // touch scrollback).
    const CURSOR_HOME_CLEAR_BELOW = new Uint8Array([0x1b, 0x5b, 0x48, 0x1b, 0x5b, 0x4a]); // ESC[H ESC[J
    // Replay the disk snapshot UNDER the live viewport on a normal reattach.
    // Only ever runs once, on the first reattach after mount when xterm is
    // still empty (a bridge-recovery reattach mid-session must not repaint
    // stale scrollback over the live buffer). Skipped for alt-screen panes:
    // their durable scrollback lives in the normal buffer (persisted with the
    // alt frame excluded) and the harness repaints its own alt frame on attach,
    // so replaying here would fight that paint.
    let snapshotReplayedOnReattach = false;
    const replaySnapshotUnderViewport = (generation: number, snapshot: Uint8Array): void => {
      if (snapshot.byteLength === 0) return;
      // Enqueue at the pinned generation so a concurrent channel rotation
      // (recover retry) discards this stale replay instead of corrupting the
      // fresh buffer.
      pump.enqueue(generation, snapshot);
      pump.enqueue(generation, CURSOR_HOME_CLEAR_BELOW);
    };
    // §4.4 — throttled resize plumbing. ResizeObserver ticks can arrive at
    // display refresh rate while pane geometry is changing; every dispatched
    // resize still runs against the latest measured xterm dimensions, but
    // in-flight tmux round-trips collapse to a single follow-up resize.
    //
    // Crucially: we DO NOT hook `term.onResize` — fit.fit() triggers it, which
    // would produce a duplicate `terminal_resize` invoke per host change.
    let lastCols = -1;
    let lastRows = -1;
    let resizeInFlight = false;
    // Latest request that arrived while a round-trip was outstanding, and the
    // reason the currently armed timer will fire with. Only the newest survives;
    // dims are re-measured at fire time, so an older response completing can
    // never overwrite newer geometry.
    let queuedReason: ResizeReason | null = null;
    let pendingReason: ResizeReason | null = null;
    let lastResizeDispatchMs = 0;
    // Host box + cell metrics the last successful fit measured. A show that
    // returns to exactly these skips the fit entirely: xterm is already sized
    // for this host, so there is nothing to measure and nothing to tell tmux.
    const fitted = { width: -1, height: -1, fontSize: -1, dpr: -1 };
    const currentDpr = (): number => globalThis.devicePixelRatio || 1;
    /** Measured host box, or null while the host is `display:none` / zero-sized
     *  — fitting then yields junk dims that must never reach tmux. */
    const hostBox = (): { width: number; height: number } | null => {
      if (!host) return null;
      const width = host.clientWidth;
      const height = host.clientHeight;
      if (width <= 0 || height <= 0) return null;
      return { width, height };
    };
    const fitIsCurrent = (box: { width: number; height: number }): boolean =>
      fitted.width === box.width &&
      fitted.height === box.height &&
      fitted.fontSize === (term?.options.fontSize ?? -1) &&
      fitted.dpr === currentDpr();
    /** A pending forced sync outranks a later soft reason; everything else is
     *  latest-wins (the dims themselves are always measured fresh). */
    const mergeReason = (prev: ResizeReason | null, next: ResizeReason): ResizeReason =>
      prev && isForcedResizeReason(prev) ? prev : next;
    const pushResize = (reason: ResizeReason): void => {
      if (props.visible === false) return;
      if (!term || !fit) return;
      if (resizeInFlight) {
        queuedReason = mergeReason(queuedReason, reason);
        return;
      }
      const box = hostBox();
      if (!box) return;
      const force = isForcedResizeReason(reason);
      const shouldRepin = shouldAutoStickToBottomOnResize(props.kind) && isViewportAtBottom(term);
      try {
        fit.fit();
      } catch {
        return;
      }
      fitted.width = box.width;
      fitted.height = box.height;
      fitted.fontSize = term.options.fontSize ?? -1;
      fitted.dpr = currentDpr();
      const id = sessionId();
      if (!id) return;
      if (!force && term.cols === lastCols && term.rows === lastRows) return;
      if (term.cols < MIN_REATTACH_COLS || term.rows < MIN_REATTACH_ROWS) return;
      lastCols = term.cols;
      lastRows = term.rows;
      if (shouldRepin) scheduleResizeRepin(false);
      resizeInFlight = true;
      lastResizeDispatchMs = performance.now();
      void invoke("terminal_resize", {
        sessionId: id,
        cols: term.cols,
        rows: term.rows,
      })
        .then(() => {
          if (shouldRepin) scheduleResizeRepin(true);
        })
        .catch((e) => {
          lastCols = -1;
          lastRows = -1;
          console.error("[TerminalPane] terminal_resize failed", e);
        })
        .finally(() => {
          resizeInFlight = false;
          const next = queuedReason;
          queuedReason = null;
          if (next) scheduleResize(next);
        });
    };
    /** Re-measure a show exactly once after the DOM has committed. Under the
     *  `warm-residency` presentation policy a hidden host is `display: none`,
     *  so it still measures 0x0 in the same Solid flush that runs the
     *  visibility effect — measuring only there would leave the pane
     *  permanently unfitted. rAF is raced against a timeout because rAF does
     *  not fire on a hidden page. */
    let showRetryArmed = false;
    const retryShowAfterCommit = (): void => {
      if (showRetryArmed) return;
      showRetryArmed = true;
      let fired = false;
      const retry = (): void => {
        if (fired) return;
        fired = true;
        showRetryArmed = false;
        if (props.visible === false || !term) return;
        const box = hostBox();
        // Still unmeasurable: the host is genuinely not laid out. Do not chain
        // another frame — the next real show/geometry event re-arms this.
        if (!box || fitIsCurrent(box)) return;
        armResize("show");
      };
      try {
        requestAnimationFrame(retry);
      } catch {
        /* non-DOM environment */
      }
      setTimeout(retry, 0);
    };
    const armResize = (reason: ResizeReason): void => {
      pendingReason = mergeReason(pendingReason, reason);
      if (resizeTimer !== null) {
        // A shell's ordinary geometry stream stays on its existing throttle
        // window; every other reason re-arms so it fires on the short path.
        if (reason === "geometry" && !isHarnessKind(props.kind)) return;
        clearTimeout(resizeTimer);
        resizeTimer = null;
      }
      const elapsed = performance.now() - lastResizeDispatchMs;
      const delay = terminalResizeScheduleDelay(props.kind, pendingReason, elapsed);
      resizeTimer = setTimeout(() => {
        resizeTimer = null;
        const fire = pendingReason ?? reason;
        pendingReason = null;
        pushResize(fire);
      }, delay);
    };
    const scheduleResize = (reason: ResizeReason): void => {
      if (props.visible === false) return;
      // Showing a view whose host still measures exactly what xterm last fitted
      // to is free: no fit, no tmux round-trip, and no harness settle timer in
      // front of the view becoming usable.
      if (reason === "show") {
        const box = hostBox();
        if (!box) {
          retryShowAfterCommit();
          return;
        }
        if (fitIsCurrent(box)) return;
      }
      armResize(reason);
    };
    // §4.1 — gated spawn. Harnesses (Ink-based TUIs) paint their banner at
    // the moment of attach, so the very first PTY frame should land at the
    // real viewport dimensions. Wait until we have fitted dims before the
    // backend creates the tmux session.
    //
    // Reattach path: if we already have a persisted `sessionId`, ask the
    // backend to open a new PTY-attached `tmux attach-session` against the
    // surviving tmux session instead of creating a new one. tmux's attached
    // client redraws the viewport natively on connect, so xterm shows the
    // current pane state without any custom replay. On any failure (session
    // gone after reap, registry mismatch) fall back to `trySpawn` — the
    // backend returns a structured "not-found" string for that case.
    let hasSpawned = false;
    const persistedSessionId = props.sessionId;
    let persistedSessionMissing = false;
    if (persistedSessionId) {
      registerPersistedPane();
      countedPersistedPane = true;
    }
    // The focused pane is "usable" the moment its first attach resolves: mark
    // the startup metric and take keyboard focus so the first keystroke lands
    // without a click. Never steals focus from an input the user already has.
    const markInteractive = (): void => {
      if (!props.active) return;
      markBoot("first-interactive");
      const ae = document.activeElement;
      if (!ae || ae === document.body) term?.focus();
    };
    let reattachInFlightRetries = 0;

    const owningTabAlive = (): boolean => {
      if (!props.cellId || !props.tabId) return true;
      return isTabAlive(props.cellId, props.tabId) && !isTabPendingReset(props.cellId, props.tabId);
    };

    const reattachSession = (
      targetSessionId: string,
      options: {
        fallbackToSpawn: boolean;
        reason: "reattach" | "recover";
        /** Disk snapshot bytes to replay UNDER the live viewport, preloaded by
         *  the caller. Only set on the first normal reattach for a non-alt
         *  pane (see `tryReattach`). */
        replaySnapshot?: Uint8Array | null;
      },
    ): void => {
      if (!targetSessionId) return;
      if (!term || !fit) return;
      // Measure xterm's current dims so the backend opens the PTY at the
      // right size — tmux's attached client uses the PTY size as the
      // effective viewport, so this size flows straight through to the
      // inner harness's first SIGWINCH-free paint.
      try {
        fit.fit();
      } catch {
        return;
      }
      const cols = term.cols;
      const rows = term.rows;
      if (cols < MIN_REATTACH_COLS || rows < MIN_REATTACH_ROWS) return;
      // Mark as spawned synchronously so the resize observer doesn't race
      // into trySpawn while we're still negotiating with the backend.
      hasSpawned = true;
      lastCols = cols;
      lastRows = rows;
      setSessionId(targetSessionId);
      if (options.reason === "recover") {
        bridgeRecoveryInFlight = true;
        setBridgeRecoveryUiState("reconnecting");
      }
      const attachChannel = rotateOutputChannel(options.reason === "recover");
      // Replay the preloaded disk snapshot at the freshly-pinned generation
      // BEFORE the bridge's live viewport bytes arrive, so older scrollback is
      // restored beneath the live screen (finding: snapshot never replayed on
      // the normal restart path). Enqueued synchronously here so it always
      // precedes the bridge's first frame on the same generation.
      if (
        !snapshotReplayedOnReattach &&
        options.replaySnapshot &&
        options.replaySnapshot.byteLength > 0
      ) {
        snapshotReplayedOnReattach = true;
        replaySnapshotUnderViewport(pump.generation(), options.replaySnapshot);
      }
      logLifecycle(options.reason, paneId, targetSessionId);
      void invoke<ReconnectResult>("terminal_reattach", {
        args: {
          session_id: targetSessionId,
          kind: props.kind,
          project_slug: props.projectSlug,
          worktree_id: props.worktreeId,
          cols,
          rows,
        },
        onData: attachChannel,
      })
        .then((result) => {
          const id = result.sessionId;
          reattachInFlightRetries = 0;
          markInteractive();
          // Success — the output channel is live. Resize will be pushed by
          // the observer's first post-attach tick below.
          bridgeRecoveryInFlight = false;
          setBridgeRecoveryAttempts(0);
          setBridgeRecoveryUiState("idle");
          setErrorMsg(null);
          setExitState(null);
          props.onSpawned?.(id);
          if (result.historyStatus === "unavailable") {
            // Replay the persisted scrollback beneath the (empty) live viewport
            // so the pane shows prior content instead of going blank.
            writeLocalSnapshotFallback(targetSessionId);
            if (result.recoverable) {
              // Contract 3: the tracked harness row survives but the in-place
              // resume couldn't commit right now. Surface the Recover overlay
              // (its button drives `recoverDeadPaneRef` → terminal_respawn_dead)
              // instead of abandoning the `harness_session_id`. Do NOT set
              // `persistedSessionMissing` / fall through to a fresh spawn.
              setSessionId(targetSessionId);
              setExitState({ code: 0 });
            }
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
        .catch((e) => {
          bridgeRecoveryInFlight = false;
          const message = String(e);
          if (message.includes("reattach-in-flight")) {
            hasSpawned = false;
            setSessionId(targetSessionId);
            if (reattachInFlightRetries >= MAX_REATTACH_IN_FLIGHT_RETRIES) {
              setErrorMsg("Reattach is still busy; try reconnecting this pane again.");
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
          setSessionId(null);
          setErrorMsg(null);
          trySpawn();
        })
        .finally(settleInitialAttach);
    };

    const tryReattach = (): void => {
      if (hasSpawned || !persistedSessionId) return;
      if (persistedSessionMissing) {
        trySpawn();
        return;
      }
      // Non-alt panes (shells / inline harnesses) preload their disk snapshot so
      // `reattachSession` can replay older scrollback beneath the live viewport.
      // Alt-screen panes skip this — their harness repaints its own frame and
      // the normal-buffer snapshot is only a last-resort fallback. The async
      // load can't gate the `hasSpawned` latch (the ResizeObserver would race
      // into a second attempt), so latch synchronously here and resolve the
      // bytes before invoking. If load fails or returns nothing, reattach still
      // proceeds with no replay.
      const wantsSnapshotReplay =
        !snapshotReplayedOnReattach && term?.buffer.active.type !== "alternate";
      if (!wantsSnapshotReplay) {
        hasSpawned = true;
        reattachSession(persistedSessionId, {
          fallbackToSpawn: true,
          reason: "reattach",
        });
        return;
      }
      hasSpawned = true;
      const target = persistedSessionId;
      void loadTerminalSnapshotBytes(target)
        .catch(() => null)
        .then((snapshot) => {
          // Release the latch before delegating: reattachSession re-latches
          // synchronously after its own viewport-size gate, and if it bailed
          // early (too-small pane) we want the retry path open again.
          hasSpawned = false;
          if (persistedSessionMissing) {
            trySpawn();
            return;
          }
          reattachSession(target, {
            fallbackToSpawn: true,
            reason: "reattach",
            replaySnapshot: snapshot,
          });
        });
    };

    function recoverBridge(targetSessionId: string): void {
      if (bridgeRecoveryInFlight) return;
      if (!term || !fit) return;
      setBridgeRecoveryAttempts((n) => n + 1);
      reattachSession(targetSessionId, { fallbackToSpawn: false, reason: "recover" });
    }
    // Surface the closure-bound handlers to the JSX layer below.
    manualReconnectRef = (): void => {
      const id = sessionId();
      if (!id) return;
      setBridgeRecoveryAttempts(0);
      setBridgeRecoveryUiState("reconnecting");
      recoverBridge(id);
    };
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
      if (hasSpawned) return;
      if (!isHarnessKind(props.kind)) return;
      if (!term || !fit) return;
      try {
        fit.fit();
      } catch {
        return;
      }
      const cols = term.cols;
      const rows = term.rows;
      if (cols < MIN_REATTACH_COLS || rows < MIN_REATTACH_ROWS) return;
      hasSpawned = true;
      lastCols = cols;
      lastRows = rows;
      setSessionId(targetSessionId);
      setRespawningDead(true);
      setWaking({ longAway: isLongAway(targetSessionId) });
      const respawnChannel = rotateOutputChannel(true);
      logLifecycle("recover", paneId, targetSessionId);
      void invoke<ReconnectResult>("terminal_respawn_dead", {
        args: {
          session_id: targetSessionId,
          kind: props.kind,
          project_slug: props.projectSlug,
          worktree_id: props.worktreeId,
          cols,
          rows,
        },
        onData: respawnChannel,
      })
        .then(async (result) => {
          setRespawningDead(false);
          setWaking(null);
          markInteractive();
          if (result.historyStatus === "unavailable") {
            setErrorMsg(result.message ?? "Provider recovery is unavailable for this pane");
            if (result.recoverable) {
              // Contract 3: the in-place `--resume` couldn't commit right now,
              // but the tracked harness row survives — the conversation can
              // still be recovered later via the Recover overlay. Mirror the
              // `tryReattach` branch: replay the disk snapshot under the current
              // (rotated, empty) viewport, KEEP the recoverable ghost, and
              // surface the Recover overlay (its button drives
              // `recoverDeadPaneRef` -> terminal_respawn_dead) instead of
              // abandoning the `harness_session_id` by falling through to a
              // fresh empty chat. Do NOT set `persistedSessionMissing` / drop to
              // trySpawn. The snapshot stays on the live generation because no
              // fresh spawn will run on it.
              writeLocalSnapshotFallback(targetSessionId);
              setSessionId(targetSessionId);
              setExitState({ code: 0 });
              return;
            }
            // Not recoverable — fall back to the standard reattach/spawn flow so
            // the user still gets a working harness. Order the disk snapshot
            // BEFORE the fresh spawn on the shared write-pump generation: await
            // the bytes and enqueue them synchronously on the current generation
            // FIRST, then release the spawn gate so trySpawn's harness output
            // lands AFTER the snapshot on the same generation. Without the await
            // the async snapshot read raced the fresh harness's first frame and
            // prior scrollback could render below the new prompt (order-racy
            // fallback finding).
            const generation = pump.generation();
            const snapshot = await loadTerminalSnapshotBytes(targetSessionId).catch(() => null);
            if (snapshot && snapshot.byteLength > 0) {
              pump.enqueue(generation, snapshot);
            }
            hasSpawned = false;
            persistedSessionMissing = true;
            // Re-run the unified decision now that the gate is released so the
            // fresh spawn fires deterministically after the snapshot (rather
            // than waiting on the next resize tick, which would also work but
            // leaves the pane blank under the snapshot until then).
            runGatedInitialDecision();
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
        .catch((e) => {
          console.warn("[TerminalPane] reboot-recover terminal_respawn_dead failed", e);
          setRespawningDead(false);
          setWaking(null);
          // A hard failure here says nothing about the conversation: the
          // tracked row (and its `harness_session_id`) is still on disk. Keep
          // the pane on its session behind the Recover overlay instead of
          // releasing the spawn gate — that silently replaced the pane with a
          // fresh, empty harness and orphaned the old conversation.
          writeLocalSnapshotFallback(targetSessionId);
          setSessionId(targetSessionId);
          setExitState({ code: 0 });
          setErrorMsg(`Could not bring this session back: ${String(e)}`);
        })
        .finally(settleInitialAttach);
    };

    recoverDeadPaneRef = (): void => {
      if (respawningDead()) return;
      if (!isHarnessKind(props.kind)) return;
      const id = sessionId();
      if (!id || !term || !fit) return;
      try {
        fit.fit();
      } catch {
        return;
      }
      const cols = term.cols;
      const rows = term.rows;
      if (cols < MIN_REATTACH_COLS || rows < MIN_REATTACH_ROWS) return;
      setRespawningDead(true);
      const respawnChannel = rotateOutputChannel(true);
      logLifecycle("recover", paneId, id);
      void invoke<ReconnectResult>("terminal_respawn_dead", {
        args: {
          session_id: id,
          kind: props.kind,
          project_slug: props.projectSlug,
          worktree_id: props.worktreeId,
          cols,
          rows,
        },
        onData: respawnChannel,
      })
        .then((result) => {
          setRespawningDead(false);
          if (result.historyStatus === "unavailable") {
            setErrorMsg(result.message ?? "Provider recovery is unavailable for this pane");
            // Replay any persisted disk snapshot so the manual Recover attempt
            // still surfaces prior pane content rather than leaving it blank.
            writeLocalSnapshotFallback(id);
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
        .catch((e) => {
          console.warn("[TerminalPane] terminal_respawn_dead failed", e);
          setRespawningDead(false);
          setErrorMsg(String(e));
        });
    };

    const trySpawn = (): void => {
      if (hasSpawned) return;
      if (props.visible === false) return;
      if (!owningTabAlive()) return;
      if (!term || !fit) return;
      try {
        fit.fit();
      } catch {
        return;
      }
      const cols = term.cols;
      const rows = term.rows;
      if (cols < MIN_SPAWN_COLS || rows < MIN_SPAWN_ROWS) return;
      // Mark as spawned synchronously so the observer can't double-fire.
      hasSpawned = true;
      lastCols = cols;
      lastRows = rows;
      const args: SpawnArgs = {
        project_slug: props.projectSlug,
        worktree_id: props.worktreeId,
        kind: props.kind,
        cwd: props.cwd,
        cols,
        rows,
        initial_prompt: props.initialPrompt,
        model_override: props.modelOverride,
      };
      logLifecycle("spawn", paneId, sessionId());
      void invoke<string>("terminal_spawn", {
        args,
        onData: channel,
      })
        .then((id) => {
          // Cmd+R "reset-harness" can pull the owning tab while this spawn was
          // still in flight (oldSessionId was undefined when the user fired
          // Cmd+R). If the tab is gone or flagged for reset, the resolved
          // session is doomed — kill it instead of plumbing it into the store
          // as an invisible zombie.
          if (props.cellId && props.tabId) {
            const stillAlive = isTabAlive(props.cellId, props.tabId);
            const flagged = isTabPendingReset(props.cellId, props.tabId);
            if (!stillAlive || flagged) {
              void invoke("terminal_kill", { sessionId: id }).catch((e: unknown) => {
                console.warn("[TerminalPane] post-spawn cleanup kill failed", e);
              });
              return;
            }
          }
          setSessionId(id);
          // A fresh session is live — whatever the failed reattach/recover
          // before it reported no longer describes this pane.
          setErrorMsg(null);
          props.onSpawned?.(id);
          markInteractive();
        })
        .catch((e) => {
          console.error("[TerminalPane] terminal_spawn failed", e);
          setErrorMsg(String(e));
          // Spawn failed — let a later resize retry by releasing the gate.
          hasSpawned = false;
        })
        .finally(settleInitialAttach);
    };

    // Relaunch a crashed SHELL in place (Task 6). Harnesses get `--resume` via
    // `recoverDeadPaneRef`; a plain shell has no conversation to resume, so the
    // "relaunch" is simply: drop the dead session id, clear the exit overlay,
    // reset the spawn gate, and run a fresh `trySpawn` on the same surface (a
    // rotated channel so any late bytes from the dead PTY fall on the floor).
    relaunchShellRef = (): void => {
      if (isHarnessKind(props.kind)) return;
      const dead = sessionId();
      if (dead) {
        void invoke("terminal_kill", { sessionId: dead }).catch((e: unknown) => {
          console.warn("[TerminalPane] relaunch kill failed", e);
        });
      }
      setExitState(null);
      setErrorMsg(null);
      setSessionId(null);
      persistedSessionMissing = true;
      hasSpawned = false;
      rotateOutputChannel(true);
      trySpawn();
    };

    // Unified first-mount spawn/reattach decision. ALL three entry points (the
    // post-fonts/stable-size gate, the ResizeObserver pre-spawn retry, and
    // `requestVisibleResize`) route through here so the `recoverable_after_reboot`
    // flag is honoured consistently. It is read fresh on every call (not
    // captured), so a late-arriving recover ghost (see the rehydrate-race
    // finding) still routes to recovery as long as `hasSpawned` hasn't latched.
    //
    // 4-way decision:
    //   1. recoverable-after-reboot harness  -> tryRecoverAfterReboot (--resume)
    //   2. persisted && !missing             -> tryReattach (+ snapshot replay)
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
    // through both waits so resize/visibility retriggers can't skip the queue;
    // later retries (post-gate) call decideInitialSurface directly because
    // rehydrateGateSettled short-circuits the await.
    // ponytail: priority sampled once at enqueue; add a bump() if switching
    // projects mid-boot feels slow.
    let initialDecisionStarted = false;
    const runGatedInitialDecision = (): void => {
      if (hasSpawned) return;
      if (initialDecisionStarted) return;
      if (rehydrateGateSettled || !persistedSessionId) {
        decideInitialSurface();
        return;
      }
      initialDecisionStarted = true;
      void awaitRehydrateReady().then(async (shouldDecide) => {
        // Skip the decision when the gate was cancelled by onCleanup — `term` is
        // already null and the trySpawn/tryReattach/tryRecoverAfterReboot guards
        // would early-return anyway, but not running at all avoids the stray
        // late call entirely.
        if (!shouldDecide) {
          initialDecisionStarted = false;
          return;
        }
        const priority: AttachPriority = props.active ? 0 : props.visible === false ? 2 : 1;
        const release = await acquireAttachSlot(priority);
        initialDecisionStarted = false;
        if (!term) {
          // Unmounted while queued.
          release();
          return;
        }
        releaseAttachSlot = release;
        decideInitialSurface();
        // Bailed before invoking (viewport too small, tab gone): free the slot
        // now; the ResizeObserver retry runs ungated later.
        if (!hasSpawned) settleInitialAttach();
      });
    };

    requestVisibleResize = (reason: ResizeReason): void => {
      scheduleResize(reason);
      runGatedInitialDecision();
    };

    let selfHealInFlight = false;
    const selfHeal = (): void => {
      if (selfHealInFlight) return;
      if (!isHarnessKind(props.kind)) return;
      const id = sessionId();
      if (!id || !term || !fit) return;
      try {
        fit.fit();
      } catch {
        return;
      }
      const cols = term.cols;
      const rows = term.rows;
      if (cols < MIN_REATTACH_COLS || rows < MIN_REATTACH_ROWS) return;

      selfHealInFlight = true;
      hasSpawned = true;
      lastCols = cols;
      lastRows = rows;
      setExitState(null);
      setErrorMsg(null);
      setBridgeRecoveryAttempts(0);
      setBridgeRecoveryUiState("reconnecting");
      const selfHealChannel = rotateOutputChannel(true);

      logLifecycle("self-heal", paneId, id);
      void invoke<ReconnectResult>("terminal_self_heal", {
        args: {
          session_id: id,
          kind: props.kind,
          project_slug: props.projectSlug,
          worktree_id: props.worktreeId,
          cols,
          rows,
        },
        onData: selfHealChannel,
      })
        .then((result) => {
          selfHealInFlight = false;
          if (result.historyStatus === "unavailable") {
            setErrorMsg(result.message ?? "Provider recovery is unavailable for this pane");
            setBridgeRecoveryUiState("idle");
            // Replay any persisted disk snapshot so a failed self-heal still
            // shows prior pane content instead of a blank buffer.
            writeLocalSnapshotFallback(id);
            return;
          }
          const nextId = result.sessionId;
          setSessionId(nextId);
          props.onSpawned?.(nextId);
          updateSessionState(nextId, props.kind, "idle");
          applyAgentStateToTerminal(nextId, "idle");
          setBridgeRecoveryAttempts(0);
          setBridgeRecoveryUiState("idle");
          // The backend minted a fresh PTY: tell it our dims even if xterm's
          // are unchanged.
          requestVisibleResize?.("recovery-sync");
        })
        .catch((e) => {
          selfHealInFlight = false;
          console.warn("[TerminalPane] terminal_self_heal failed", e);
          setBridgeRecoveryUiState("idle");
          setErrorMsg(String(e));
        });
    };

    function onTerminalSelfHeal(ev: Event): void {
      const detail = (ev as CustomEvent<TerminalSelfHealEventDetail>).detail;
      if (!detail) return;
      if (props.cellId && detail.cellId !== props.cellId) return;
      if (props.tabId && detail.tabId !== props.tabId) return;
      if (detail.sessionId && detail.sessionId !== sessionId()) return;
      selfHeal();
    }
    window.addEventListener("raum:terminal-self-heal", onTerminalSelfHeal);

    // Recover a dead/errored session in place, driven from outside the pane
    // (e.g. the attention-rail's batch "Restart"). Routes through
    // `recoverDeadPaneRef`, which builds the full ReattachArgs + onData channel
    // and resumes the conversation — the rail can't call `terminal_respawn_dead`
    // directly because that command streams pane I/O over a Channel it has no
    // surface for. Matched to this pane by its current session id.
    function onTerminalRecoverRequested(ev: Event): void {
      const sid = (ev as CustomEvent<{ sessionId?: string }>).detail?.sessionId;
      if (!sid || sid !== sessionId()) return;
      recoverDeadPaneRef?.();
    }
    window.addEventListener("raum:terminal-recover-requested", onTerminalRecoverRequested);

    void (async () => {
      unlistenBridgeLost = await listen<{ sessionId: string; exitCode: number }>(
        "terminal:bridge-lost",
        (ev) => {
          const id = sessionId();
          if (!id || ev.payload.sessionId !== id) return;
          if (exitState()) return;
          if (bridgeRecoveryAttempts() >= MAX_BRIDGE_RECOVERY_ATTEMPTS) {
            // Auto-retries already exhausted — surface the persistent
            // "Connection lost" banner so the user can manually trigger
            // another attempt.
            setBridgeRecoveryUiState("lost");
            return;
          }
          recoverBridge(id);
        },
      );
    })();

    // §4.4 — dual-mode observer: pre-spawn it triggers trySpawn; post-spawn
    // it schedules a throttled latest-wins resize. Solid's
    // ref assignment has already run by the time onMount fires, so `host`
    // is guaranteed non-null here.
    //
    // When the user drags a grid divider, `<DividerLayer>` stamps
    // `.is-resizing` on the root `[data-dnd-root="true"]` element and clears
    // it on pointerup. Pane DnD uses the same class while the preview tree is
    // active. We still resize tmux during those interactions; the class only
    // tells us to issue an immediate final flush on pointerup so the harness
    // ends at the exact committed geometry.
    const gridRoot = (host as HTMLElement).closest<HTMLElement>('[data-dnd-root="true"]');
    const isDragging = (): boolean => gridRoot?.classList.contains("is-resizing") ?? false;

    // Pre-spawn retry gate. Once the initial-spawn stable-size gate below
    // resolves and fires the first spawn attempt, this flag flips. Only then
    // does the main ResizeObserver retry spawn on subsequent resizes (e.g.
    // host was below MIN_SPAWN_COLS at gate open and grew later). Without
    // the gate the observer would race: a transient mid-mount resize could
    // trigger an early spawn at the wrong width.
    let initialSpawnGateOpen = false;
    if (typeof ResizeObserver !== "undefined") {
      resizeObserver = new ResizeObserver(() => {
        if (hasSpawned) {
          if (props.visible === false) return;
          if (isDragging()) {
            resizePendingFromDrag = true;
          }
          scheduleResize("geometry");
          return;
        }
        if (!initialSpawnGateOpen) return;
        // Route through the unified gated decision so a host that was too small
        // at gate-open (and only grew later) still honours the recover flag
        // instead of falling straight into tryReattach/trySpawn.
        runGatedInitialDecision();
      });
      resizeObserver.observe(host);
    }

    if (gridRoot) {
      // One shared MutationObserver per grid root, fanned out to every pane —
      // a dozen panes watching the same node for the same class flip is a
      // dozen callbacks per mutation for identical work.
      stopGridClassObserver = observeGridRootClass(gridRoot, () => {
        // Class-attribute flips only; ignore if the drag is still active.
        if (gridRoot.classList.contains("is-resizing")) return;
        if (!resizePendingFromDrag) return;
        resizePendingFromDrag = false;
        // Drag just ended and the last ResizeObserver tick may have raced
        // with pointerup. Force the pump to measure now so tmux lands on the
        // committed geometry without waiting for the next throttle window.
        scheduleResize("geometry-commit");
      });
    }

    // Layout motion commit. The surface frame glides to a new rect on a CSS
    // transition (split, close, swap, maximize/restore — `.surface-motion` in
    // styles.css), so the ResizeObserver above sees a stream of intermediate
    // sizes and a harness correctly holds its refit behind the settle window.
    // When the transition ends nothing more is coming: commit straight away
    // so the terminal snaps to its final cols/rows right as the pane lands,
    // not a settle window later.
    const surfaceFrame = (host as HTMLElement).closest<HTMLElement>(".terminal-surface-frame");
    if (surfaceFrame) {
      const onLayoutTransitionEnd = (e: TransitionEvent): void => {
        if (e.target !== surfaceFrame) return;
        const p = e.propertyName;
        if (p !== "left" && p !== "right" && p !== "top" && p !== "bottom") return;
        if (!hasSpawned || isDragging()) return;
        scheduleResize("geometry-commit");
      };
      surfaceFrame.addEventListener("transitionend", onLayoutTransitionEnd);
      stopLayoutMotionCommit = () =>
        surfaceFrame.removeEventListener("transitionend", onLayoutTransitionEnd);
    }

    // After fonts load (or a 500 ms safety timeout), kick the first measurement.
    // `document.fonts.ready` never rejects but can stall indefinitely on
    // offline / blocked-font networks — the race keeps us responsive.
    const fontsReady: Promise<void> =
      typeof document !== "undefined" && document.fonts?.ready
        ? document.fonts.ready.then(
            () => undefined,
            () => undefined,
          )
        : Promise.resolve();
    const fontsTimeout = new Promise<void>((resolve) =>
      setTimeout(resolve, FONTS_READY_TIMEOUT_MS),
    );
    const fontsSettled = Promise.race([fontsReady, fontsTimeout]);

    // Wait for the host's measured size to be stable for
    // STABLE_SPAWN_QUIET_MS, with a hard cap of STABLE_SPAWN_HARD_CAP_MS.
    // This prevents the harness from booting at a transient mid-launch /
    // mid-maximise size whose width then becomes permanent for any TUI
    // hard-wrapped output (Ink, etc. — see docstring on the constants).
    // Returns immediately if ResizeObserver isn't available.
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
        let observer: ResizeObserver | null = null;
        let settled = false;
        const finish = (): void => {
          if (settled) return;
          settled = true;
          if (quietTimer !== null) clearTimeout(quietTimer);
          if (hardCapTimer !== null) clearTimeout(hardCapTimer);
          try {
            observer?.disconnect();
          } catch {
            /* best-effort */
          }
          resolve();
        };
        const armQuiet = (): void => {
          if (quietTimer !== null) clearTimeout(quietTimer);
          quietTimer = setTimeout(finish, STABLE_SPAWN_QUIET_MS);
        };
        observer = new ResizeObserver(() => {
          const w = target.offsetWidth;
          const h = target.offsetHeight;
          if (w === lastWidth && h === lastHeight) return;
          lastWidth = w;
          lastHeight = h;
          armQuiet();
        });
        observer.observe(target);
        armQuiet();
        hardCapTimer = setTimeout(finish, STABLE_SPAWN_HARD_CAP_MS);
      });
    })();

    void Promise.all([fontsSettled, stableHostSize]).then(() => {
      requestAnimationFrame(() => {
        // Open the pre-spawn retry gate first. If `trySpawn` / `tryReattach`
        // bails on a too-small viewport, the main ResizeObserver below will
        // retry on the next resize.
        initialSpawnGateOpen = true;
        if (!term) return;
        // Unified gated decision: routes recover-after-reboot panes to
        // tryRecoverAfterReboot (--resume), persisted panes to tryReattach
        // (which opens a PTY-attached client against the existing tmux session
        // and replays the disk snapshot under the live viewport), and otherwise
        // trySpawn. The rehydrate gate inside ensures a Recover ghost that
        // lands late still routes to recovery before hasSpawned latches.
        runGatedInitialDecision();
        if (persistedSessionId) {
          // Post-reattach: match the current host dims if the viewport changed
          // since the prior run. Not a forced sync — the attach itself already
          // told the backend the dims it measured.
          scheduleResize("geometry");
        }
      });
    });

    // §4.5 — per-keystroke input plumbing. Safe to attach before spawn:
    // `sessionId()` is null until spawn resolves, which short-circuits the
    // invoke.
    term.onData((chunk) => {
      const id = sessionId();
      if (!id) return;
      void invoke("terminal_send_keys", {
        sessionId: id,
        keys: chunk,
      }).catch((e) => {
        console.error("[TerminalPane] terminal_send_keys failed", e);
      });
      // CONTRACT C — broadcast fan-out. When the synced-input "fleet" mode is on
      // and this pane is a member, mirror the keystroke to every OTHER member so
      // the user can drive several harnesses at once. Guarded to never echo back
      // to `id` itself. Cheap: the membership checks are O(1)/O(n-small) and only
      // run when broadcast is active.
      if (isBroadcastActive() && isBroadcastMember(id)) {
        for (const memberId of broadcastMemberIds()) {
          if (memberId === id) continue;
          void invoke("terminal_send_keys", {
            sessionId: memberId,
            keys: chunk,
          }).catch((e) => {
            console.error("[TerminalPane] broadcast terminal_send_keys failed", e);
          });
        }
      }
    });

    // True when this pane's xterm textarea owns keyboard focus. Used to scope
    // the focus-local shortcuts (⌘F find, ⌘+/⌘-/⌘0 zoom) so they only fire for
    // the terminal the user is actually typing in.
    const terminalHasFocus = (): boolean => {
      const ta = term?.textarea;
      return !!ta && document.activeElement === ta;
    };
    // True when keyboard focus is anywhere inside THIS pane's chrome (the
    // terminal textarea or the find box input). Used to keep ⌘F owned locally
    // even while the find box itself has focus, so a second ⌘F never escapes to
    // the global spotlight dock. The find box is a sibling of `host` under the
    // pane shell, so we match on the shell's `data-pane-id` rather than `host`.
    const paneOwnsFocus = (): boolean => {
      const active = document.activeElement;
      if (!(active instanceof HTMLElement)) return false;
      return active.closest("[data-pane-id]")?.getAttribute("data-pane-id") === paneId;
    };

    // ⌘F (in-pane find) is routed through the SINGLE keymap `global-search`
    // handler instead of a capture-phase listener: the previous approach bet
    // on this pane's listener being registered before the spotlight dock's,
    // but panes mount AFTER <KeymapProvider> at the app root, so the bet was
    // backwards and ⌘F opened BOTH the dock and the find box. Now the dock's
    // global-search handler checks whether a terminal owns focus and, if so,
    // dispatches `raum:pane-find-requested`; the focused pane (matched by
    // `paneOwnsFocus`) opens its find box and nothing else fires.
    const onPaneFindRequested = (): void => {
      if (paneOwnsFocus()) setFindOpen(true);
    };
    window.addEventListener("raum:pane-find-requested", onPaneFindRequested);
    onCleanup(() => window.removeEventListener("raum:pane-find-requested", onPaneFindRequested));

    // Font-zoom shortcuts (⌘=/⌘+ in, ⌘-/⌘_ out, ⌘0 reset) stay on a capture
    // listener — they aren't bound in the keymap, so there's no handler to
    // race. They only fire while the TERMINAL itself has focus (not the find
    // input), so typing in the find box reaches the input.
    const onPaneShortcut = (e: KeyboardEvent): void => {
      const mod = e.metaKey || e.ctrlKey;
      if (!mod || e.altKey) return;
      if (!terminalHasFocus()) return;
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
        return;
      }
    };
    window.addEventListener("keydown", onPaneShortcut, { capture: true });
    onCleanup(() => {
      window.removeEventListener("keydown", onPaneShortcut, { capture: true });
    });

    // Shared "Copied" flash used by the auto-copy-on-selection path and the
    // right-click Copy / Copy All actions.
    const flashCopied = (): void => {
      setCopiedFlash(true);
      if (copyFlashTimer !== null) clearTimeout(copyFlashTimer);
      copyFlashTimer = setTimeout(() => {
        copyFlashTimer = null;
        setCopiedFlash(false);
      }, COPY_FLASH_MS);
    };
    // Copy the current selection (auto-fired on selection release, and the
    // menu's Copy item). No-op when nothing is selected.
    const copySelection = async (): Promise<void> => {
      if (!term || !term.hasSelection()) return;
      const text = term.getSelection();
      if (!text || text.trim().length === 0) return;
      try {
        if (!navigator.clipboard?.writeText) return;
        await navigator.clipboard.writeText(text);
      } catch {
        return;
      }
      flashCopied();
    };

    // Right-click menu actions. Defined here so they close over the live `term`
    // / `serializeAddon` refs; the JSX menu below calls into them.
    const copyAllBuffer = async (): Promise<void> => {
      if (!serializeAddon || !navigator.clipboard?.writeText) return;
      let text: string;
      try {
        // Serialize the full scrollback + viewport as plain text.
        text = serializeAddon.serialize();
      } catch {
        return;
      }
      if (!text) return;
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        return;
      }
      flashCopied();
    };
    const clearBuffer = (): void => {
      try {
        term?.clear();
      } catch {
        /* best-effort */
      }
    };
    const pasteFromClipboard = async (): Promise<void> => {
      const id = sessionId();
      if (!id) return;
      let text = "";
      let hasImage = false;
      try {
        text = (await navigator.clipboard?.readText?.()) ?? "";
        if (!text) {
          const items = (await navigator.clipboard?.read?.()) ?? [];
          hasImage = items.some((it) => it.types.some((t) => t.startsWith("image/")));
        }
      } catch {
        return;
      }
      if (text) {
        void invoke("terminal_paste_text", { sessionId: id, text }).catch((err) => {
          console.error("[TerminalPane] terminal_paste_text failed", err);
        });
      } else if (hasImage) {
        // Same Ctrl+V hand-off as onHostPaste: the harness reads the image.
        void invoke("terminal_send_keys", { sessionId: id, keys: "\x16" }).catch((err) => {
          console.error("[TerminalPane] terminal_send_keys (image paste) failed", err);
        });
      }
    };
    contextActionsRef = {
      copySelection,
      copyAll: copyAllBuffer,
      copySessionReference: async () => {
        await copySessionReference(sessionId());
      },
      paste: pasteFromClipboard,
      selectAll: () => term?.selectAll(),
      clear: clearBuffer,
      scrollToTop: () => {
        try {
          term?.scrollToTop();
        } catch {
          /* best-effort */
        }
        syncScrollState();
      },
      openFind: () => setFindOpen(true),
      openLink: (uri: string) => {
        void openUrl(uri).catch((e) => console.warn("[TerminalPane] openUrl failed", e));
      },
    };

    // Auto-copy on selection release (Zellij-style). Fires on mouseup so a
    // mid-drag selection doesn't clobber the clipboard, and on Shift keyup so
    // keyboard-driven selections are covered too.
    //
    // We listen for mouseup on `window`, not `host`, because a selection that
    // starts inside the pane often ends outside it — e.g. dragging bottom-to-top
    // the cursor crosses the top edge of the pane before release. A flag set on
    // mousedown-inside-host scopes the window listener to drags owned by this
    // pane so other panes' mouseups don't trigger a spurious copy here.
    // (`copySelection` + the "Copied" flash are defined above, near the
    // right-click menu actions that reuse them.)
    let dragActive = false;
    const onMouseDown = (ev: MouseEvent): void => {
      // A double-click's second mousedown triggers xterm's native
      // word-selection — and double-click is bound to toggle maximize.
      // Don't arm the copy path for those clicks, otherwise the clipboard
      // gets clobbered on every maximize toggle.
      if (ev.detail >= 2) {
        dragActive = false;
        return;
      }
      dragActive = true;
    };
    const onWindowMouseUp = (ev: MouseEvent): void => {
      if (!dragActive) return;
      dragActive = false;
      if (ev.detail >= 2) return;
      void copySelection();
    };
    const onKeyUp = (ev: KeyboardEvent): void => {
      if (ev.key !== "Shift") return;
      void copySelection();
    };
    host.addEventListener("mousedown", onMouseDown);
    window.addEventListener("mouseup", onWindowMouseUp);
    // On the host: keyup from the terminal's textarea bubbles here.
    host.addEventListener("keyup", onKeyUp);
    onCleanup(() => {
      host?.removeEventListener("mousedown", onMouseDown);
      host?.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("mouseup", onWindowMouseUp);
      window.removeEventListener("raum:terminal-self-heal", onTerminalSelfHeal);
      window.removeEventListener("raum:terminal-recover-requested", onTerminalRecoverRequested);
    });

    // §4.7 — register with the global search registry.
    createEffect(() => {
      if (!term || !search) return;
      registerTerminal({
        paneId,
        sessionId: sessionId(),
        kind: props.kind,
        projectSlug: props.projectSlug ?? null,
        worktreeId: props.worktreeId ?? null,
        terminal: term,
        search,
        revealBufferLine: (buffer: TerminalBufferKind, row: number) => {
          if (!term) return;
          if (buffer === "normal" && term.buffer.active.type === "alternate") {
            openHistoryOverlay(row);
            return;
          }
          setHistoryOverlay(null);
          term.scrollToLine(row);
        },
        focus: () => {
          try {
            host?.scrollIntoView({ block: "nearest", inline: "nearest" });
          } catch {
            /* non-fatal */
          }
          term?.focus();
        },
      });
    });
  });

  onCleanup(() => {
    logLifecycle("cleanup", paneId, sessionId());
    requestVisibleResize = null;
    // Clear any pending snapshot debounce timer for EVERY session id this pane
    // ever registered BEFORE disposing xterm below, so a queued timer (or the
    // quit-time flush) can never serialize a disposed terminal. A pane's id
    // rotates over its lifetime (provider-replace / self-heal / recover), and
    // each rotation leaves a stale `sources` entry under the old id pointing at
    // this same live term/addon; cancelling only the CURRENT id would leave
    // those stale ids to serialize the disposed addon at quit-flush. The
    // freshest content is preserved by the quit-flush path
    // (`flushAllTerminalSnapshotsNow`) on app close; an individual tab close is
    // user-intentional teardown and its snapshot is GC'd when the session dies.
    const cleanupSessionId = sessionId();
    if (cleanupSessionId) registeredSnapshotIds.add(cleanupSessionId);
    for (const id of registeredSnapshotIds) cancelTerminalSnapshotPersist(id);
    registeredSnapshotIds.clear();
    unlistenProcessExited?.();
    unlistenBridgeLost?.();
    unsubscribeTheme?.();
    unsubscribeTheme = null;
    unregisterTerminal(paneId);
    if (resizeTimer !== null) {
      clearTimeout(resizeTimer);
      resizeTimer = null;
    }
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
    // the post-gate decision from running on this disposed pane.
    cancelRehydrateGate?.();
    cancelRehydrateGate = null;
    settleInitialAttach();
    cancelBackfill();
    clearResizeRepin();
    try {
      resizeObserver?.disconnect();
    } catch {
      /* best-effort */
    }
    try {
      stopGridClassObserver?.();
    } catch {
      /* best-effort */
    }
    stopGridClassObserver = null;
    stopLayoutMotionCommit?.();
    stopLayoutMotionCommit = null;
    try {
      fit?.dispose();
    } catch {
      /* best-effort */
    }
    try {
      search?.dispose();
    } catch {
      /* best-effort */
    }
    try {
      webLinks?.dispose();
    } catch {
      /* best-effort */
    }
    try {
      scrollDisposable?.dispose();
    } catch {
      /* best-effort */
    }
    try {
      term?.dispose();
    } catch {
      /* best-effort */
    }
    // The Tauri Channel has no explicit dispose; dropping references is
    // sufficient. Nulling xterm handles here makes leaks observable in tests.
    term = null;
    fit = null;
    search = null;
    webLinks = null;
    setSearchAddon(null);
    contextActionsRef = null;
    relaunchShellRef = null;
    scrollDisposable = null;
  });

  return (
    <div
      class="terminal-pane-shell relative flex h-full min-h-0 w-full min-w-0 flex-col overflow-hidden rounded-lg"
      classList={{ "ring-2 ring-inset ring-foreground/30": dropTargetPaneId() === paneId }}
      style={{ border: `2px solid ${borderColor()}` }}
      data-pane-id={paneId}
      data-session-id={sessionId() ?? ""}
      data-testid="terminal-pane"
      onContextMenu={(e) => {
        // The global suppressor already kills the native menu; we just open our
        // own at the click point. Snapshot the hovered link (if any) so the
        // menu can offer "Open Link" for it.
        e.preventDefault();
        setContextMenuLink(hoveredLink);
        // The menu is `absolute` inside this shell, so convert the viewport
        // click point into shell-local coordinates.
        const rect = e.currentTarget.getBoundingClientRect();
        setContextMenu({ x: e.clientX - rect.left, y: e.clientY - rect.top });
      }}
    >
      <div
        ref={(el) => {
          host = el;
        }}
        class="min-h-0 min-w-0 flex-1 overflow-hidden"
      />
      <Show when={findOpen()}>
        <PaneFindOverlay
          search={searchAddon()}
          // Decorations must be enabled for the addon's `onDidChangeResults`
          // (and thus the match count) to fire. A muted amber highlight reads
          // against both light and dark terminal backgrounds; the active match
          // gets a brighter fill + border so the current hit stands out.
          decorations={{
            matchBackground: "#5c4a1f",
            matchOverviewRuler: "#d9a441",
            activeMatchBackground: "#d9a441",
            activeMatchBorder: "#f0c869",
            activeMatchColorOverviewRuler: "#f0c869",
          }}
          onClose={() => {
            setFindOpen(false);
            // Hand keyboard focus back to the terminal so typing resumes.
            term?.focus();
          }}
        />
      </Show>
      <Show when={hasDetachedHistory()}>
        <button
          type="button"
          onClick={() => openHistoryOverlay()}
          class="absolute top-3 left-3 z-20 rounded-full border border-border-strong bg-popover px-2.5 py-1 text-[11px] font-medium text-foreground shadow-[var(--shadow-md)] transition-colors hover:bg-hover"
          title="Browse preserved history"
        >
          History
        </button>
      </Show>
      <div
        class="pointer-events-none absolute top-2 right-2 z-20 flex items-center gap-1 rounded-md bg-foreground/95 px-2 py-1 text-[11px] font-medium text-background shadow-[var(--shadow-sm)] transition-opacity duration-150"
        classList={{ "opacity-100": copiedFlash(), "opacity-0": !copiedFlash() }}
        aria-hidden={!copiedFlash()}
      >
        <CopyIcon class="h-3.5 w-3.5" />
        <span>Copied</span>
      </div>
      <Show when={isScrolledUp()}>
        <button
          type="button"
          onClick={() => {
            term?.scrollToBottom();
            setIsScrolledUp(false);
          }}
          class="focus-ring group absolute right-3 bottom-3 z-20 flex h-9 w-9 items-center justify-center rounded-full bg-popover text-foreground shadow-[var(--shadow-md)] transition-[transform,box-shadow,background-color] duration-200 ease-out hover:-translate-y-0.5 hover:bg-hover hover:shadow-[var(--shadow-lg),0_0_18px_-4px_color-mix(in_oklab,var(--project-accent,var(--foreground))_45%,transparent)]"
          aria-label="Scroll to bottom"
          title="Scroll to bottom"
        >
          <span
            class="pointer-events-none absolute inset-0 rounded-full bg-[radial-gradient(circle_at_50%_20%,color-mix(in_oklab,var(--foreground)_22%,transparent),transparent_70%)]"
            aria-hidden="true"
          />
          <ChevronDownIcon class="relative h-4 w-4 transition-transform duration-200 ease-out group-hover:translate-y-0.5" />
        </button>
      </Show>
      {errorMsg() ? (
        <div class="border-t border-destructive/40 bg-destructive/10 px-2 py-1 text-[11px] text-destructive">
          {errorMsg()}
        </div>
      ) : null}
      <Show when={historyOverlay()}>
        {(overlay) => (
          <div class="absolute inset-0 z-30 flex flex-col bg-scrim-strong">
            <div class="flex items-center justify-between border-b border-border px-3 py-2">
              <div class="text-[11px] uppercase tracking-[0.18em] text-muted-foreground">
                Preserved History
              </div>
              <button
                type="button"
                onClick={() => setHistoryOverlay(null)}
                class="focus-ring rounded-md border border-border px-2 py-1 text-[11px] font-medium text-foreground hover:bg-hover"
              >
                Close
              </button>
            </div>
            <div
              ref={(el) => {
                historyViewport = el;
              }}
              class="min-h-0 flex-1 overflow-auto px-3 py-3"
            >
              <div class="space-y-0.5 font-mono text-xs text-foreground">
                <For each={overlay().lines}>
                  {(line, index) => (
                    <div
                      data-history-row={index()}
                      class="grid grid-cols-[4rem_minmax(0,1fr)] gap-3 rounded px-2 py-0.5"
                      classList={{
                        "bg-active text-foreground": overlay().highlightRow === index(),
                        "text-foreground-dim": line.length === 0,
                      }}
                    >
                      <span class="select-none text-right text-[10px] text-foreground-subtle">
                        {index()}
                      </span>
                      <span class="whitespace-pre-wrap break-words">
                        {line.length > 0 ? line : "\u00a0"}
                      </span>
                    </div>
                  )}
                </For>
              </div>
            </div>
          </div>
        )}
      </Show>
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
        {(pos) => {
          const close = (): void => {
            setContextMenu(null);
            setContextMenuLink(null);
          };
          // Run an action then dismiss. Re-focus the terminal afterwards so
          // keyboard input resumes (except for Find, which steals focus).
          const run = (fn: () => void | Promise<void>, keepFocus = false): void => {
            void Promise.resolve(fn());
            close();
            if (!keepFocus) term?.focus();
          };
          return (
            <>
              {/* Full-pane backdrop: a click/right-click anywhere dismisses. */}
              <div
                class="absolute inset-0 z-40"
                onMouseDown={close}
                onContextMenu={(e) => {
                  e.preventDefault();
                  close();
                }}
              />
              <div
                class="floating-surface absolute z-50 min-w-[10rem] rounded-lg border border-border-subtle bg-popover p-1 text-popover-foreground shadow-[var(--shadow-md)]"
                style={{ left: `${pos().x}px`, top: `${pos().y}px` }}
                ref={(el) => {
                  // Clamp into the pane once laid out so the menu never
                  // overflows the right/bottom edge.
                  queueMicrotask(() => {
                    const shell = el.offsetParent;
                    if (!(shell instanceof HTMLElement)) return;
                    const maxX = shell.clientWidth - el.offsetWidth - 4;
                    const maxY = shell.clientHeight - el.offsetHeight - 4;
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
                        class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                        onClick={() => run(() => contextActionsRef?.openLink(uri()))}
                      >
                        Open Link
                      </button>
                      <div class="my-1 h-px bg-border-subtle" />
                    </>
                  )}
                </Show>
                <button
                  type="button"
                  class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                  onClick={() => run(() => contextActionsRef?.copySelection())}
                >
                  Copy
                </button>
                <button
                  type="button"
                  class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                  onClick={() => run(() => contextActionsRef?.paste())}
                >
                  Paste
                </button>
                <button
                  type="button"
                  class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                  onClick={() => run(() => contextActionsRef?.copyAll())}
                >
                  Copy All
                </button>
                <Show when={isHarnessKind(props.kind)}>
                  <button
                    type="button"
                    class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                    title="Copy a reference you can paste into another agent so it can read or message this session"
                    onClick={() => run(() => contextActionsRef?.copySessionReference())}
                  >
                    Copy Session Reference
                  </button>
                </Show>
                <button
                  type="button"
                  class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                  onClick={() => run(() => contextActionsRef?.selectAll())}
                >
                  Select All
                </button>
                <button
                  type="button"
                  class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                  onClick={() => run(() => contextActionsRef?.scrollToTop())}
                >
                  Scroll to Top
                </button>
                <div class="my-1 h-px bg-border-subtle" />
                <button
                  type="button"
                  class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                  onClick={() => run(() => contextActionsRef?.openFind(), true)}
                >
                  Find…
                </button>
                <button
                  type="button"
                  class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                  onClick={() => run(() => contextActionsRef?.clear())}
                >
                  Clear
                </button>
                <Show when={sessionId()}>
                  {(id) => (
                    <button
                      type="button"
                      class="focus-ring flex w-full items-center rounded-md px-2 py-1.5 text-left font-mono text-[12px] text-foreground hover:bg-hover"
                      title="Attach your own terminal app to this session (a second view of the same session)"
                      onClick={() =>
                        run(async () => {
                          try {
                            await invoke("terminal_open_external", { sessionId: id() });
                          } catch (e) {
                            console.warn("[TerminalPane] terminal_open_external failed", e);
                          }
                        })
                      }
                    >
                      Open in Terminal App
                    </button>
                  )}
                </Show>
              </div>
            </>
          );
        }}
      </Show>
    </div>
  );
};

export default TerminalPane;
