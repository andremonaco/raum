import { Component, For, Show, createEffect, createMemo, createSignal, onCleanup } from "solid-js";

import { type Rect } from "../../lib/layoutTree";
import { enteringPaneIds } from "../../lib/paneMotion";
import {
  sameSurfaceDescriptor,
  type TerminalSurfaceDescriptor,
} from "../../lib/terminalSurfaceProjection";
import { claimPaneFocus, isNativeBodySession, setSessionParked } from "../../lib/nativeGrid";
import {
  LAYOUT_UNIT,
  focusedPaneId,
  maxAnimTargetId,
  removeCellTab,
  runtimeLayoutStore,
  setTabSessionId,
  toggleMaximize,
} from "../../stores/runtimeLayoutStore";
import { TerminalPane } from "../terminal-pane";
import { AutoLabelBinder } from "./auto-label-binder";
import { consumeReviewSpawn } from "./review-spawn";
import { consumeRunSpawn, consumeRunSpawnFailure } from "../../lib/suggestedCommands";
import { rectStyle, requestTerminalKill } from "./utils";

/**
 * How long a pane may stay hidden before it is parked: its tab goes out to the
 * native grid with `nativeBody: false`, so the grid destroys the native
 * terminal, scrollback and all, and the backend drops the session's output
 * instead of routing it. The bridge keeps running (activity, snapshots and
 * `output-activity` still see every chunk), and tmux remains the source of
 * truth: shown again, the session is routed again and the backend seeds the
 * recreated terminal from tmux (`native_term.rs`). The pane's `TerminalPane`
 * stays mounted throughout, so nothing reattaches. Agent and shell panes
 * alike.
 *
 * Long enough that flipping between a couple of views keeps the terminal (no
 * re-seed), short enough that a backgrounded project stops costing anything.
 */
export const PARK_HIDDEN_AFTER_MS = 30_000;

// ---- TerminalSurfaceLayer: one pane per tab/session, parked when hidden ------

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
  // The pane being maximized or restored (`.pane-max-anim-target`) stays
  // painted while the other surfaces recede, so its overlays move with the
  // native pane.
  const isMaxAnimTarget = createMemo(
    () => !!props.surface.cellId && maxAnimTargetId() === props.surface.cellId,
  );
  // Layout motion gate. A surface glides to a new rect (in lockstep with its
  // native frame — `.surface-motion` in styles.css) only once it has been on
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
  // it would still lay out. The maximize animation target keeps its
  // presentation until the animation ends, because it animates a surface the
  // projection has already stopped calling visible. Siblings of a maximized
  // pane are unaffected — the projector keeps them `visible` and CSS covers
  // them by z-index, so they never reach this branch.
  const hiddenByDisplay = createMemo(() => !visible() && !isMaxAnimTarget());
  // Parking — see `PARK_HIDDEN_AFTER_MS`. The deadline runs while the pane
  // is hidden with a session; showing it ends the parking.
  const [parked, setParked] = createSignal(false);
  const mustStayDrawn = createMemo(() => visible() || isMaxAnimTarget());
  createEffect(() => {
    if (mustStayDrawn()) {
      setParked(false);
      return;
    }
    if (!props.surface.sessionId) return;
    const timer = setTimeout(() => setParked(true), PARK_HIDDEN_AFTER_MS);
    onCleanup(() => clearTimeout(timer));
  });
  // Parking releases the native terminal (`nativeBody: false`).
  createEffect(() => {
    const sessionId = props.surface.sessionId;
    if (!parked() || !sessionId) return;
    setSessionParked(sessionId, true);
    onCleanup(() => setSessionParked(sessionId, false));
  });

  // The native grid (`lib/nativeGrid.ts`) draws this session's terminal: the
  // pane paints no sheet of its own under it (styles.css).
  const nativeBody = createMemo(() => isNativeBodySession(props.surface.sessionId));

  const style = createMemo<Record<string, string>>(() => {
    // The last known rect is kept either way: show must not have to wait for a
    // geometry round-trip to know where the pane goes.
    const r = rect() ?? { id: props.surface.key, x: 0, y: 0, w: LAYOUT_UNIT, h: LAYOUT_UNIT };
    const style: Record<string, string> = {
      ...rectStyle(r),
      visibility: visible() ? "visible" : "hidden",
      "pointer-events": visible() ? "auto" : "none",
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

  // A double-click on the pane's body toggles maximize, as one on a native
  // body does. Only the bare body counts: the pane's web overlays (find box,
  // exit overlay, menu, jump button) sit beside it.
  function onSurfaceDoubleClick(e: MouseEvent): void {
    const { cellId } = props.surface;
    if (!cellId) return;
    const target = e.target instanceof Element ? e.target : null;
    if (!target?.closest("[data-terminal-host]")) return;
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
      }}
      data-pane-id={props.surface.key}
      data-cell-id={props.surface.cellId}
      data-session-id={props.surface.sessionId ?? ""}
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
        <TerminalPane
          surfaceKey={props.surface.key}
          kind={props.surface.kind}
          sessionId={props.surface.sessionId}
          projectSlug={props.surface.projectSlug}
          worktreeId={props.surface.worktreeId}
          cellId={props.surface.cellId}
          tabId={props.surface.tabId}
          visible={visible()}
          active={isActive()}
          initialPrompt={props.surface.initialPrompt}
          promptAuthor={props.surface.promptAuthor}
          modelOverride={props.surface.modelOverride}
          initialRun={props.surface.initialRun}
          onSpawnError={(error) =>
            consumeRunSpawnFailure(props.surface.cellId, props.surface.tabId, error)
          }
          recoverableAfterReboot={props.surface.recoverableAfterReboot}
          onSpawned={(sessionId) => {
            if (props.surface.cellId && props.surface.tabId) {
              setTabSessionId(props.surface.cellId, props.surface.tabId, sessionId);
              // Cross-harness review: if this tab was created as a reviewer
              // pane, link the new session to the reviewed one and clear the
              // pending fields so re-spawn paths don't re-link.
              consumeReviewSpawn(props.surface.cellId, props.surface.tabId, sessionId);
              // Run suggested commands: a shell opened to run an agent's
              // commands becomes that agent's runner.
              consumeRunSpawn(props.surface.cellId, props.surface.tabId, sessionId);
            }
          }}
          onRequestClose={() => {
            closeSurface();
          }}
        />
      </div>
    </div>
  );
};
