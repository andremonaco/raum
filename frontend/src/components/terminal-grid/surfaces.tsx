import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  on,
  onCleanup,
} from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { type Rect } from "../../lib/layoutTree";
import { dropTargetPaneId } from "../../lib/fileDrop";
import { dragState } from "../../lib/paneDnD";
import { enteringPaneIds } from "../../lib/paneMotion";
import {
  sameSurfaceDescriptor,
  type TerminalSurfaceDescriptor,
} from "../../lib/terminalSurfaceProjection";
import { flushTerminalSnapshotNow } from "../../lib/terminalSnapshotPersistence";
import {
  claimPaneFocus,
  isNativeBodySession,
  nativeGridActive,
  setSessionParked,
} from "../../lib/nativeGrid";
import {
  LAYOUT_UNIT,
  focusedPaneId,
  maxAnimTargetId,
  removeCellTab,
  runtimeLayoutStore,
  setTabSessionId,
  toggleMaximize,
} from "../../stores/runtimeLayoutStore";
import { agentStore, isAcknowledgedReactive } from "../../stores/agentStore";
import { TerminalPane } from "../terminal-pane";
import { AutoLabelBinder } from "./auto-label-binder";
import { consumeReviewSpawn } from "./review-spawn";
import { rectStyle, requestTerminalKill } from "./utils";

/**
 * How long an agent pane may stay hidden before its terminal is parked.
 *
 * Every pane used to keep a live xterm for the whole session: its buffers, its
 * DOM, and — because output kept streaming to it — a parser run over every
 * frame of an agent nobody was looking at. With a few dozen panes that was most
 * of the webview's memory and CPU. Parking drops the terminal entirely and has
 * the backend stop shipping the pane's output (`terminal_park`); tmux remains
 * the source of truth, and showing the pane again mounts a fresh terminal that
 * reattaches exactly like it does after an app restart.
 *
 * Long enough that flipping between a couple of views stays instant (no
 * reattach), short enough that a backgrounded project stops costing anything.
 *
 * With the native grid (`lib/nativeGrid.ts`) a parked session's native
 * terminal goes too: its tab is sent with `nativeBody: false`, the grid
 * destroys the terminal and the backend stops routing the output to it.
 */
export const PARK_HIDDEN_AFTER_MS = 30_000;

/**
 * Longest a pane coming back from parking waits for the native grid to draw
 * its session again before it mounts its web terminal anyway — normally one
 * snapshot round trip. See `awaitingNative` in `TerminalSurfaceHost`.
 */
const NATIVE_RETURN_TIMEOUT_MS = 1_000;

/**
 * Shell panes are never parked: their scrollback lives in xterm, cross-pane
 * search reads it from there, and an idle shell costs next to nothing.
 */
function isParkableKind(kind: string): boolean {
  return kind !== "shell";
}

// ---- TerminalSurfaceLayer: one terminal per tab/session, parked when hidden --

export const TerminalSurfaceLayer: Component<{ surfaces: TerminalSurfaceDescriptor[] }> = (
  props,
) => {
  const byKey = createMemo(() => new Map(props.surfaces.map((surface) => [surface.key, surface])));
  const keys = createMemo(() => props.surfaces.map((surface) => surface.key));

  return (
    <div class="terminal-surface-layer absolute inset-0">
      <For each={keys()}>
        {(key) => {
          // Per-key identity guard: the global projector reruns whenever ANY
          // surface's geometry/membership changes, but a host only needs a new
          // descriptor when one of ITS fields actually moved. Returning the
          // previous object keeps every downstream memo in this host from
          // re-evaluating (and, at 100 sessions, keeps a single pane's rect
          // change off the other 99 hosts).
          const surface = createMemo<TerminalSurfaceDescriptor | null>((prev) => {
            const next = byKey().get(key) ?? null;
            if (prev && next && sameSurfaceDescriptor(prev, next)) return prev;
            return next;
          }, null);
          return (
            <Show when={surface()}>{(current) => <TerminalSurfaceHost surface={current()} />}</Show>
          );
        }}
      </For>
    </div>
  );
};

export const TerminalSurfaceHost: Component<{ surface: TerminalSurfaceDescriptor }> = (props) => {
  if (import.meta.env.DEV) {
    const k = props.surface.key;
    const sid = props.surface.sessionId ?? "—";
    console.log(`%c[flicker-debug] TerminalSurfaceHost MOUNT key=${k} sid=${sid}`, "color:#08c");
    onCleanup(() => {
      console.log(
        `%c[flicker-debug] TerminalSurfaceHost CLEANUP key=${k} sid=${sid}`,
        "color:#c30",
      );
    });
  }
  const [lastRect, setLastRect] = createSignal<Rect | null>(null);
  createEffect(() => {
    const rect = props.surface.rect;
    if (rect && rect.w > 0 && rect.h > 0) setLastRect(rect);
  });

  const rect = createMemo(() => props.surface.rect ?? lastRect());
  const visible = createMemo(() => props.surface.visible && rect() !== null);
  // Focus lives OUTSIDE the surface projection (it used to be a projector
  // input, so every pane click rebuilt the whole descriptor list). Reproduce
  // the projector's old `visible && activeTab && focusedCell === cellId` from
  // narrow accessors instead: the scalar focused-cell signal plus this pane's
  // own `activeTabId`. Orphan surfaces have no cell/tab and are never active.
  const isActiveTab = createMemo(() => {
    const { cellId, tabId } = props.surface;
    if (!cellId || !tabId) return false;
    return runtimeLayoutStore.panes[cellId]?.activeTabId === tabId;
  });
  const isActive = createMemo(
    () => visible() && isActiveTab() && focusedPaneId() === props.surface.cellId,
  );
  // True when this surface owns the pane currently being dragged. The
  // `.surface-dragging-source` CSS rule then translates it with the same
  // `--drag-dx`/`--drag-dy` the chrome uses, so the live terminal rides
  // alongside its chrome card while the rest of the grid reflows underneath.
  const isDragSource = createMemo(
    () => !!props.surface.cellId && props.surface.cellId === dragState()?.sourceId,
  );
  // Mirror the chrome's edge-snap dock so the live terminal pixels click into
  // the landing slot alongside their card.
  const isEdgeSnappedSource = createMemo(() => {
    if (!isDragSource()) return false;
    const s = dragState();
    return !!s && s.armed && s.zone !== null && s.targetId !== null;
  });
  const fileDropActive = createMemo(
    () => props.surface.kind !== "shell" && dropTargetPaneId() === props.surface.key,
  );
  // Mirrors `LeafFrame`'s `pane-unread-completed` so the green ring is
  // robust to states where the chrome layer is translated/hidden (drag,
  // maximize animation). The CSS rule targets `.leaf-frame.pane-unread-completed`
  // which both chrome and surface frames share via their `.leaf-frame` class.
  const isUnreadCompleted = createMemo(() => {
    const sid = props.surface.sessionId;
    if (!sid) return false;
    const state = agentStore.sessions[sid]?.state;
    if (state !== "completed" && state !== "errored") return false;
    return !isAcknowledgedReactive(sid);
  });
  // Mirrors LeafFrame's `.pane-max-anim-target` so the surface stays painted
  // while every other surface is hidden during a maximize/restore — without
  // the mirror the chrome would animate alone and the live xterm pixels
  // would either snap or be covered by sibling chrome above the layer.
  const isMaxAnimTarget = createMemo(
    () => !!props.surface.cellId && maxAnimTargetId() === props.surface.cellId,
  );
  // Layout motion gate. A surface glides to a new rect (in lockstep with its
  // chrome frame — `.surface-motion` in styles.css) only once it has been on
  // screen for a painted frame. One that is just now being shown (tab switch,
  // project switch, spotlight) still carries the rect it was parked at, and
  // must land on its new one directly rather than fly across the grid.
  const [motionReady, setMotionReady] = createSignal(false);
  createEffect(() => {
    if (!visible()) {
      setMotionReady(false);
      return;
    }
    // Two frames: the first commits the shown rect, the second guarantees it
    // was painted there before a transition can start from it.
    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => setMotionReady(true));
    });
    onCleanup(() => {
      cancelAnimationFrame(first);
      cancelAnimationFrame(second);
    });
  });
  const isEntering = createMemo(
    () => !!props.surface.cellId && enteringPaneIds().has(props.surface.cellId),
  );
  // A hidden host is taken out of layout entirely: under `visibility: hidden`
  // it would still lay out and its terminal would still draw. Two transitions
  // keep their presentation until the gesture ends, because both animate a
  // surface the projection has already stopped calling visible: the drag
  // source (it rides `--drag-dx/dy` and must stay painted under the cursor)
  // and the maximize animation target. Siblings of a maximized pane are
  // unaffected — the projector keeps them `visible` and CSS covers them by
  // z-index, so they never reach this branch.
  const hiddenByDisplay = createMemo(() => !visible() && !isDragSource() && !isMaxAnimTarget());
  // Parking — see `PARK_HIDDEN_AFTER_MS`. `parked` only ever turns true after
  // the backend confirmed it stopped delivering this session's output; a pane
  // without a live bridge (never spawned, still attaching, dead) keeps its
  // terminal and is asked again later.
  const [parked, setParked] = createSignal(false);
  const mustStayMounted = createMemo(() => visible() || isDragSource() || isMaxAnimTarget());
  let parkTimer: ReturnType<typeof setTimeout> | null = null;
  const clearParkTimer = (): void => {
    if (parkTimer !== null) clearTimeout(parkTimer);
    parkTimer = null;
  };
  const armParkTimer = (): void => {
    clearParkTimer();
    parkTimer = setTimeout(() => {
      parkTimer = null;
      const sessionId = props.surface.sessionId;
      if (mustStayMounted() || parked()) return;
      if (!sessionId) {
        armParkTimer();
        return;
      }
      void invoke<boolean>("terminal_park", { sessionId })
        .catch(() => false)
        .then((accepted) => {
          // Shown again (or re-pointed at another session) while the request
          // was in flight: the mounted terminal stays, and its next reattach
          // un-parks the backend side.
          if (mustStayMounted() || props.surface.sessionId !== sessionId) return;
          if (!accepted) {
            armParkTimer();
            return;
          }
          // Last look at the buffer before it goes away (inline-mode harnesses
          // keep real scrollback in xterm; reattach replays this under tmux's
          // live screen, the same as after an app restart).
          flushTerminalSnapshotNow(sessionId);
          setParked(true);
        });
    }, PARK_HIDDEN_AFTER_MS);
  };
  // Coming back from parking while the native grid runs. The session returns
  // as a native body and the grid recreates its terminal, blank. The web
  // terminal mounts only once the grid routes the session again: its
  // reattach builds a new bridge whose first chunk is tmux's exact repaint
  // of the screen, and that must land in the new native terminal, not in the
  // hidden web one. On top of that the native terminal's first size report
  // nudges tmux so the program repaints (`native_term.rs`). The timeout keeps
  // a grid that never routes the session from holding the web terminal back.
  const [awaitingNative, setAwaitingNative] = createSignal(false);
  let nativeReturnTimer: ReturnType<typeof setTimeout> | null = null;
  const stopAwaitingNative = (): void => {
    if (nativeReturnTimer !== null) clearTimeout(nativeReturnTimer);
    nativeReturnTimer = null;
    setAwaitingNative(false);
  };
  createEffect(() => {
    if (awaitingNative() && isNativeBodySession(props.surface.sessionId)) stopAwaitingNative();
  });
  onCleanup(() => {
    if (nativeReturnTimer !== null) clearTimeout(nativeReturnTimer);
  });

  createEffect(
    on(mustStayMounted, (stay) => {
      clearParkTimer();
      if (stay) {
        const sessionId = props.surface.sessionId;
        if (
          parked() &&
          nativeGridActive() &&
          isParkableKind(props.surface.kind) &&
          sessionId &&
          !isNativeBodySession(sessionId)
        ) {
          setAwaitingNative(true);
          if (nativeReturnTimer !== null) clearTimeout(nativeReturnTimer);
          nativeReturnTimer = setTimeout(stopAwaitingNative, NATIVE_RETURN_TIMEOUT_MS);
        }
        setParked(false);
        return;
      }
      if (isParkableKind(props.surface.kind) && !parked()) armParkTimer();
    }),
  );
  onCleanup(clearParkTimer);

  // Parking releases the native terminal as well (`nativeBody: false`). By
  // the time `parked` turns true the backend has stopped delivering output
  // to the webview, so once the grid lets go nothing draws this session.
  createEffect(() => {
    const sessionId = props.surface.sessionId;
    if (!parked() || !sessionId) return;
    setSessionParked(sessionId, true);
    onCleanup(() => setSessionParked(sessionId, false));
  });

  // The native grid (`lib/nativeGrid.ts`) draws this session's terminal: its
  // web terminal gets no output, so CSS keeps its stale pixels hidden.
  const nativeBody = createMemo(() => isNativeBodySession(props.surface.sessionId));

  const style = createMemo<Record<string, string>>(() => {
    // The last known rect is kept either way: show must not have to wait for a
    // geometry round-trip to know where the pane goes.
    const r = rect() ?? { id: props.surface.key, x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT };
    const style: Record<string, string> = {
      ...rectStyle(r),
      visibility: visible() ? "visible" : "hidden",
      // Ghost surface must pass pointer events through so destination panes
      // remain hit-testable during the drag.
      "pointer-events": visible() && !isDragSource() ? "auto" : "none",
    };
    // Dropped from the object (not set to `block`) when it no longer applies:
    // Solid removes keys that leave the style object, and the frame's own CSS
    // owns its display mode.
    if (hiddenByDisplay()) style.display = "none";
    return style;
  });

  function claimFocus(): void {
    const { cellId, tabId, sessionId, projectSlug } = props.surface;
    if (!cellId) return;
    // Shared with the native grid's `focus` event so both take the same path:
    // the activation helper (same batch/generation as every other entry
    // point), or plain focus for a project-less shell or a pane projected by
    // the cross-project spotlight, then acknowledge an unread completion.
    claimPaneFocus({ cellId, tabId, sessionId, projectSlug });
  }

  function onSurfaceDoubleClick(e: MouseEvent): void {
    const { cellId } = props.surface;
    if (!cellId) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest("input")) return;
    e.stopPropagation();
    e.preventDefault();
    toggleMaximize(cellId);
  }

  function closeSurface(): void {
    const { sessionId, cellId, tabId } = props.surface;
    requestTerminalKill(sessionId, "TerminalSurfaceHost");
    if (cellId && tabId) removeCellTab(cellId, tabId);
  }

  return (
    <div
      class="leaf-frame terminal-surface-frame flex min-h-0 min-w-0 flex-col"
      classList={{
        "surface-focused": focusedPaneId() === props.surface.cellId,
        "pane-maximized": props.surface.maximized,
        "pane-max-anim-target": isMaxAnimTarget(),
        "pane-entering": isEntering(),
        "surface-motion": motionReady(),
        "surface-dragging-source": isDragSource(),
        "is-edge-snapped": isEdgeSnappedSource(),
        "pane-unread-completed": isUnreadCompleted(),
        "file-drop-target": fileDropActive(),
      }}
      data-surface-key={props.surface.key}
      data-pane-id={props.surface.key}
      data-cell-id={props.surface.cellId}
      data-session-id={props.surface.sessionId ?? ""}
      data-dragging={isDragSource() ? "true" : "false"}
      style={style()}
      onFocusIn={claimFocus}
      onClick={claimFocus}
      onDblClick={onSurfaceDoubleClick}
    >
      <Show when={props.surface.cellId && props.surface.tabId}>
        <AutoLabelBinder
          cellId={props.surface.cellId!}
          tabId={props.surface.tabId!}
          kind={props.surface.kind}
          projectSlug={props.surface.projectSlug}
          worktreeId={props.surface.worktreeId}
          sessionId={props.surface.sessionId}
        />
      </Show>
      <div class="terminal-surface-body" data-native-term={nativeBody() ? "1" : undefined}>
        <Show when={!parked() && !awaitingNative()}>
          <TerminalPane
            surfaceKey={props.surface.key}
            kind={props.surface.kind}
            sessionId={props.surface.sessionId}
            projectSlug={props.surface.projectSlug}
            worktreeId={props.surface.worktreeId}
            cellId={props.surface.cellId}
            tabId={props.surface.tabId}
            borderColor="transparent"
            visible={visible()}
            active={isActive()}
            initialPrompt={props.surface.initialPrompt}
            modelOverride={props.surface.modelOverride}
            recoverableAfterReboot={props.surface.recoverableAfterReboot}
            onSpawned={(sessionId) => {
              if (props.surface.cellId && props.surface.tabId) {
                setTabSessionId(props.surface.cellId, props.surface.tabId, sessionId);
                // Cross-harness review: if this tab was created as a reviewer
                // pane, link the new session to the reviewed one and clear the
                // pending fields so re-spawn paths don't re-link.
                consumeReviewSpawn(props.surface.cellId, props.surface.tabId, sessionId);
              }
            }}
            onRequestClose={() => {
              closeSurface();
            }}
          />
        </Show>
      </div>
    </div>
  );
};
