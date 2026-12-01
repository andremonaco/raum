/**
 * Pane drag and drop: the web grid's pointer drag, and the layout preview a
 * drag shows before it lands.
 *
 * We intentionally avoid the HTML5 DnD API: it fights xterm.js focus and its
 * drop targets can't be sliced into zones without hacks. Plain pointer events
 * are simpler and more precise — the same pattern VSCode uses for editor
 * groups.
 *
 * Web drag lifecycle:
 *   1. `beginDrag(opts)` is called when the user drags a pane header
 *      (`.pane-drag-handle`) past its threshold. We install document-level
 *      pointermove / pointerup / keydown handlers.
 *   2. On pointermove we hit-test the pane rects (the stable real layout, see
 *      `BeginDragOptions.cells`) and classify the pointer into an edge zone of
 *      the pane under it, or of the grid near its outer edge. A pane's interior
 *      is no landing. After a short dwell on one zone the drag is `armed` and
 *      the grid previews the landing (`dragPreview`).
 *   3. On pointerup we call `onDrop` with the final { sourceId, targetId, zone }
 *      and reset. Escape cancels.
 *
 * Root-edge drops: near the outer edge of the grid container
 * (`[data-dnd-root="true"]`) the target is `ROOT_TARGET` with a directional
 * zone; the caller maps that to `movePaneToRootEdge`.
 *
 * Externally driven previews: the native grid (`lib/nativeGrid.ts`) runs its
 * own pointer drag and reports the zone it settles on. It shows the same
 * preview through `setExternalDragPreview` / `clearExternalDragPreview`,
 * without touching `dragState` (which models the web pointer drag only).
 */

import { createSignal } from "solid-js";

import {
  hasLeaf,
  leaf,
  removeLeaf,
  splitAtLeaf,
  splitAtRoot,
  type Direction,
  type LayoutNode,
} from "./layoutTree";

export const ROOT_TARGET = "__root__" as const;
export type RootTargetSentinel = typeof ROOT_TARGET;

/** Where a dragged pane lands: an edge of the pane under the pointer, or of
 *  the grid (`ROOT_TARGET`). There is no center zone. */
export type DropZone = Direction;

export interface DragState {
  sourceId: string;
  /** Pointer position in viewport coords at pointerdown. The grid derives its
   *  drag-follows-cursor transform `translate(dx, dy)` from these. */
  startPointerX: number;
  startPointerY: number;
  /** Pane (or the root sentinel) whose zone the pointer is in, or null when
   *  it is over no landing. */
  targetId: string | RootTargetSentinel | null;
  /** The zone under the pointer, or null. */
  zone: DropZone | null;
  /** True once the pointer has dwelt `EDGE_PREVIEW_DWELL_MS` on the current
   *  zone: the grid then previews the landing. */
  armed: boolean;
}

/** Hard pixel cap for an edge band's width, so a large pane's edges don't
 *  claim most of it. */
const MAX_EDGE_BAND_PX = 32;
/** Same cap for the wider hysteresis exit band (2× the enter band). */
const MAX_EDGE_EXIT_PX = 64;

const [dragState, setDragState] = createSignal<DragState | null>(null);
export { dragState };

/**
 * Live pointer position, kept OUT of `dragState` on purpose: it changes every
 * animation frame while every other field usually doesn't, and a new
 * `dragState` identity fans out to every leaf frame / surface memo in the
 * grid. Only the drag-transform effect reads these.
 */
const [dragPointerX, setDragPointerX] = createSignal(0);
const [dragPointerY, setDragPointerY] = createSignal(0);
export { dragPointerX, dragPointerY };

/**
 * Test-only hook for driving `dragState` directly. Production code MUST go
 * through `beginDrag` / `cancelDrag`; this is purely for unit tests that
 * need to assert downstream consumers (e.g. `terminalSurfaces` projection)
 * react correctly to drag-state transitions without simulating a full
 * pointer-event sequence in jsdom.
 */
export function __setDragStateForTests(next: DragState | null): void {
  setDragState(next);
}

// Zone-boundary hysteresis. The pointer has to cross the *enter* threshold
// to step into a zone, then must travel back past the wider *exit* threshold
// before the classifier will let go of it. Without this band, sub-pixel
// jitter at exactly the boundary flips the zone on every pointermove —
// pointermove fires 120 Hz on trackpads, so the preview tree ping-pongs
// faster than the 160ms CSS transition can settle → visible flicker.
const EDGE_ENTER_FRACTION = 0.15;
const EDGE_EXIT_FRACTION = 0.3;

// Same pattern for root-edge magnets, in pixels. Approach within 72px to
// trigger the snap; must move 120px away before the classifier hands control
// back to pane-level hit-testing. Prevents root↔pane flipping at the seam.
const ROOT_ENTER_MARGIN = 72;
const ROOT_EXIT_MARGIN = 120;

/** Dwell before an edge-split / root-edge preview engages. Sweeping the cursor
 *  across the drop-zone guides should just light them up; only a deliberate
 *  short hold reflows the grid into that gap (so the layout doesn't thrash as
 *  the pointer crosses zones). 140ms is long enough to feel intentional,
 *  short enough not to feel laggy. Exported for tests. */
export const EDGE_PREVIEW_DWELL_MS = 140;

/**
 * Minimal cell shape used for hit-testing. Structurally compatible with
 * the store's `RuntimeCell` so callers can pass cells directly without
 * mapping. Coordinates are in a virtual grid (x/y/w/h 0..layoutUnit)
 * matching how raum persists layouts — conversion to pixels happens
 * inside `cellToRect`.
 */
export interface HitTestCell {
  readonly id: string;
  readonly x: number;
  readonly y: number;
  readonly w: number;
  readonly h: number;
}

/** What a finished web drag reports. `targetId` or `zone` null: no landing. */
export interface DropResult {
  sourceId: string;
  targetId: string | RootTargetSentinel | null;
  zone: DropZone | null;
}

export interface BeginDragOptions {
  sourceId: string;
  event: PointerEvent;
  /** The grid host element. Used to detect root-edge drops and to scope
   *  pointer capture. */
  rootEl: HTMLElement;
  /**
   * Pane cells (in layout-unit coords) used for hit-testing throughout
   * the drag. **Snapshot semantics**: the caller passes the current
   * `runtimeLayoutStore.cells` and we rely on the real tree staying
   * unchanged until pointerup (preview tree lives only inside
   * `<TerminalGrid>` — never commits mid-drag).
   *
   * Why pass cells instead of hit-testing the DOM?
   *   The preview reflow animates pane DOM elements toward their
   *   projected positions. `elementsFromPoint` + `getBoundingClientRect`
   *   would return *animating* bounds, creating a feedback loop:
   *     cursor-in-A → target=A → A animates → cursor-out-of-A → target=null
   *     → preview clears → A animates back → cursor-in-A → …
   *   Against the stable real layout, the classification is deterministic.
   */
  cells: readonly HitTestCell[];
  /** Scale of cell.x/y/w/h. `LAYOUT_UNIT` from the store (typically 10000). */
  layoutUnit: number;
  /** Called once on pointerup, or with no landing on Escape / pointercancel. */
  onDrop: (result: DropResult) => void;
}

let activeCleanup: (() => void) | null = null;

/** Begin a pane drag. Only one drag can be active at a time; subsequent
 *  calls abort the previous one. */
export function beginDrag(opts: BeginDragOptions): void {
  cancelDrag();
  const { sourceId, event, rootEl, cells, layoutUnit, onDrop } = opts;

  const startPointerX = event.clientX;
  const startPointerY = event.clientY;

  setDragPointerX(startPointerX);
  setDragPointerY(startPointerY);
  setDragState({
    sourceId,
    startPointerX,
    startPointerY,
    targetId: null,
    zone: null,
    armed: false,
  });

  // Pending dwell timer + the zone it was scheduled for. Both must line up at
  // fire time — if the pointer has moved to another zone (or off every zone),
  // the late callback is a no-op.
  let armTimerId: ReturnType<typeof setTimeout> | null = null;

  function clearArmTimer(): void {
    if (armTimerId !== null) {
      clearTimeout(armTimerId);
      armTimerId = null;
    }
  }

  function scheduleArm(key: string): void {
    clearArmTimer();
    armTimerId = setTimeout(() => {
      armTimerId = null;
      const cur = dragState();
      if (cur && !cur.armed && dwellKey(cur.targetId, cur.zone) === key) {
        setDragState({ ...cur, armed: true });
      }
    }, EDGE_PREVIEW_DWELL_MS);
  }

  // rAF throttle for pointermove. Trackpads fire pointermove at 120+ Hz;
  // updating dragState that often causes the preview reflow to retarget
  // mid-transition. Coalesce to one update per animation frame (≤60 fps).
  let rafId = 0;
  let latestMoveEvent: PointerEvent | null = null;

  function processMove(e: PointerEvent): void {
    const prev = dragState();
    const { targetId, zone } = hitTest(e, rootEl, sourceId, cells, layoutUnit, {
      targetId: prev?.targetId ?? null,
      zone: prev?.zone ?? null,
    });

    // Dwell-to-arm, keyed on the zone: a new zone restarts the dwell, staying
    // on one keeps `armed` (and the timer already running), leaving every
    // zone cancels it.
    const key = dwellKey(targetId, zone);
    const prevKey = prev ? dwellKey(prev.targetId, prev.zone) : null;
    let armed = false;
    if (key !== null && key === prevKey) {
      armed = prev?.armed ?? false;
    } else if (key !== null) {
      scheduleArm(key);
    } else {
      clearArmTimer();
    }

    setDragPointerX(e.clientX);
    setDragPointerY(e.clientY);

    // Nothing but the cursor moved this frame — leave `dragState` identical so
    // the grid's drag memos don't recompute per frame.
    if (prev && prev.targetId === targetId && prev.zone === zone && prev.armed === armed) {
      return;
    }

    setDragState({ sourceId, startPointerX, startPointerY, targetId, zone, armed });
  }

  function onMove(e: PointerEvent): void {
    latestMoveEvent = e;
    if (rafId !== 0) return;
    rafId = requestAnimationFrame(() => {
      rafId = 0;
      const ev = latestMoveEvent;
      latestMoveEvent = null;
      if (ev) processMove(ev);
    });
  }

  function onUp(e: PointerEvent): void {
    // Classify one last time synchronously (don't wait on rAF) so the drop
    // commits against the cursor's exact position at pointerup.
    if (rafId !== 0) {
      cancelAnimationFrame(rafId);
      rafId = 0;
      latestMoveEvent = null;
    }
    processMove(e);
    const final = dragState();
    const result: DropResult = {
      sourceId,
      targetId: final?.targetId ?? null,
      zone: final?.zone ?? null,
    };

    // FLIP setup — capture the dragged pane's CURRENT visual rect (with the
    // `--drag-dx/--drag-dy` translate still applied) BEFORE we clear the drag
    // state. Only a drop that relocates the source glides; a cancelled one
    // leaves it in place. See `playFlip`.
    const committedLands =
      result.targetId !== null && result.zone !== null && result.sourceId !== result.targetId;
    const flip = committedLands ? captureFlipFirsts(rootEl, sourceId) : null;

    // `cleanup()` strips the drag transform + `.pane-dragging` class and nulls
    // `dragState`; `onDrop()` then commits the new layout (the store write
    // moves the pane's slot synchronously, but the DOM reflects it on the
    // next frame). Running the FLIP AFTER both means we measure the pane's
    // committed slot and animate the captured-vs-committed delta back to
    // identity — the released pane glides into place.
    cleanup();
    onDrop(result);
    if (flip) for (const f of flip) playFlip(f);
  }

  function onCancel(): void {
    cleanup();
    onDrop({ sourceId, targetId: null, zone: null });
  }

  // Escape cancels the drag: the preview clears as `dragState` becomes null,
  // sibling panes ease back to their committed rects, and `onDrop` is invoked
  // with no target so no mutation commits. Capture-phase + stopPropagation so
  // the keystroke can't be swallowed upstream (e.g. by the cross-project
  // view's own Escape handler) before we get it.
  function onKeyDown(e: KeyboardEvent): void {
    if (e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    onCancel();
  }

  function cleanup(): void {
    if (rafId !== 0) {
      cancelAnimationFrame(rafId);
      rafId = 0;
      latestMoveEvent = null;
    }
    clearArmTimer();
    document.removeEventListener("pointermove", onMove);
    document.removeEventListener("pointerup", onUp);
    document.removeEventListener("pointercancel", onCancel);
    document.removeEventListener("keydown", onKeyDown, true);
    document.body.style.cursor = "";
    document.body.style.userSelect = "";
    // `is-resizing` removal triggers each TerminalPane's MutationObserver
    // (terminal-pane.tsx) to flush the throttled resize pump — sibling panes
    // that reflowed during the drag end at the exact committed cols/rows.
    rootEl.classList.remove("dnd-active", "is-resizing");
    setDragState(null);
    activeCleanup = null;
  }

  activeCleanup = cleanup;
  document.addEventListener("pointermove", onMove);
  document.addEventListener("pointerup", onUp);
  document.addEventListener("pointercancel", onCancel);
  document.addEventListener("keydown", onKeyDown, true);
  document.body.style.cursor = "grabbing";
  document.body.style.userSelect = "none";
  // `dnd-active` drives the chrome's drag affordances (sibling rings,
  // ease-out reflow, etc.). `is-resizing` tells TerminalPane that the
  // speculative preview tree is active, so it can keep sending throttled live
  // resizes and force one final measurement when the drag commits/cancels.
  rootEl.classList.add("dnd-active", "is-resizing");

  // Clear any pre-existing native text selection — otherwise a stale
  // selection rectangle stays painted on xterm while the user drags, and
  // the macOS accent-blue selection fill obscures the terminal content.
  try {
    window.getSelection()?.removeAllRanges();
  } catch {
    /* best-effort */
  }
}

/** Force-cancel the current drag if any. */
export function cancelDrag(): void {
  if (activeCleanup) activeCleanup();
}

/** Identity of a drop intent for the dwell timer, or null for no landing. */
function dwellKey(
  targetId: string | RootTargetSentinel | null,
  zone: DropZone | null,
): string | null {
  if (targetId === null || zone === null) return null;
  return `${targetId}:${zone}`;
}

// ---- the previewed landing ----------------------------------------------------

/**
 * The layout a drag previews before it lands: `sourceId` lands at `zone` of
 * `targetId` (a pane, or the grid's edge for `ROOT_TARGET`).
 */
export interface DragPreview {
  /** The pane that lands. For a tab detach, the pane the tab becomes: it is
   *  not in the layout yet. */
  sourceId: string;
  targetId: string | RootTargetSentinel;
  zone: DropZone;
  /** Tab detach: the tab `tabId` leaves `fromPaneId` (which keeps its other
   *  tabs and stays where it is) and lands as pane `sourceId`. */
  detach: { fromPaneId: string; tabId: string } | null;
}

/** Whether two previews show the same landing. */
export function sameDragPreview(a: DragPreview | null, b: DragPreview | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.sourceId === b.sourceId &&
    a.targetId === b.targetId &&
    a.zone === b.zone &&
    a.detach?.fromPaneId === b.detach?.fromPaneId &&
    a.detach?.tabId === b.detach?.tabId
  );
}

const [externalPreview, setExternalPreview] = createSignal<DragPreview | null>(null, {
  equals: sameDragPreview,
});

/** How long an externally driven preview survives without being set again:
 *  if the drag that drives it never ends (its end event was lost), the real
 *  layout comes back on its own. */
export const EXTERNAL_PREVIEW_TIMEOUT_MS = 5000;

let externalTimer: ReturnType<typeof setTimeout> | null = null;
let externalListening = false;

/** A pointer press in the webview means the drag that drives the preview
 *  (which owns the mouse button while it runs) is over. */
function onPointerDownDuringExternalPreview(): void {
  clearExternalDragPreview();
}

/**
 * Show `preview` for a drag that is not the web pointer drag — the native
 * grid's. The grid then projects exactly what a web drag latched on that zone
 * projects. Each call restarts the `EXTERNAL_PREVIEW_TIMEOUT_MS` watchdog; a
 * call with the landing already shown does nothing else (no signal change, so
 * nothing recomputes). The preview ends with `clearExternalDragPreview`, the
 * watchdog, or the next pointer press in the webview. Nothing else changes: no
 * web drag state, no listeners besides that one press listener while the
 * preview shows.
 */
export function setExternalDragPreview(preview: DragPreview): void {
  setExternalPreview(preview);
  if (externalTimer !== null) clearTimeout(externalTimer);
  externalTimer = setTimeout(clearExternalDragPreview, EXTERNAL_PREVIEW_TIMEOUT_MS);
  if (!externalListening) {
    window.addEventListener("pointerdown", onPointerDownDuringExternalPreview, true);
    externalListening = true;
  }
}

/** End the externally driven preview: the real layout shows again. */
export function clearExternalDragPreview(): void {
  if (externalTimer !== null) {
    clearTimeout(externalTimer);
    externalTimer = null;
  }
  if (externalListening) {
    window.removeEventListener("pointerdown", onPointerDownDuringExternalPreview, true);
    externalListening = false;
  }
  setExternalPreview(null);
}

/** The externally driven preview, if one is showing. */
export function externalDragPreview(): DragPreview | null {
  return externalPreview();
}

/**
 * The landing the grid previews right now: the externally driven one, else
 * the web drag's once it has dwelt on a zone (`armed`). Reactive.
 */
export function dragPreview(): DragPreview | null {
  const external = externalPreview();
  if (external) return external;
  const s = dragState();
  if (!s || !s.armed || s.targetId === null || s.zone === null) return null;
  if (s.targetId === s.sourceId) return null;
  return { sourceId: s.sourceId, targetId: s.targetId, zone: s.zone, detach: null };
}

/**
 * `tree` with `preview` applied — the same tree operations the drop commits
 * (`movePaneToEdge` / `movePaneToRootEdge`: remove the pane, insert it at the
 * zone; a tab detach only inserts its new pane). Null when the preview does
 * not apply to `tree` (its pane or target is not in it, or nothing would be
 * left to split).
 */
export function previewLayout(tree: LayoutNode, preview: DragPreview): LayoutNode | null {
  const { sourceId, targetId, zone, detach } = preview;
  if (targetId === sourceId) return null;
  let rest: LayoutNode | null;
  if (detach) {
    if (!hasLeaf(tree, detach.fromPaneId) || hasLeaf(tree, sourceId)) return null;
    rest = tree;
  } else {
    if (!hasLeaf(tree, sourceId)) return null;
    rest = removeLeaf(tree, sourceId);
  }
  if (!rest) return null;
  if (targetId === ROOT_TARGET) return splitAtRoot(rest, zone, leaf(sourceId));
  if (!hasLeaf(rest, targetId)) return null;
  return splitAtLeaf(rest, targetId, zone, leaf(sourceId));
}

// ---- FLIP on drop ---------------------------------------------------------
//
// "FLIP" = First, Last, Invert, Play. On release we want the dragged pane to
// GLIDE from where the cursor left it into its committed slot. The technique:
//   • FIRST  — measure the pane's on-screen rect while the drag transform is
//              still applied (captured in `onUp` before `cleanup()`).
//   • LAST   — after the layout commit, measure the pane's resting rect.
//   • INVERT — apply a transform that visually puts the pane back at FIRST.
//   • PLAY   — next frame, transition that transform to identity, so the pane
//              slides FIRST → LAST under the settle curve.
// Position/scale only — no rotation; terminals must stay axis-aligned.

/** Settle curve + duration for the FLIP glide. Mirrors the unified layout
 *  reflow timing in styles.css (`--motion-ease` at 160 ms) so a released
 *  pane decelerates exactly like its reflowing siblings. */
const FLIP_DURATION_MS = 160;
const FLIP_EASE = "cubic-bezier(0.2, 0.9, 0.25, 1)";

interface FlipFirst {
  el: HTMLElement;
  /** Visual rect (incl. drag transform) at release. */
  first: DOMRect;
  /** True for the live xterm surface frame. The surface gets a
   *  position-only glide (no scale) so its canvas glyphs don't shear/
   *  stretch when the landing slot differs in size from the lifted
   *  source; the chrome frame keeps the full translate+scale FLIP. */
  positionOnly: boolean;
}

/** FIRST: grab EVERY frame the dragged pane owns — both the chrome card
 *  (`.terminal-chrome-frame`) and the live xterm surface
 *  (`.terminal-surface-frame`) carry `.leaf-frame[data-cell-id]`. A naive
 *  `querySelector` returns whichever paints first in the DOM (the surface),
 *  so the visible header/border would settle on a different timeline than
 *  the terminal pixels — the "not locked together" double-settle. Capturing
 *  and gliding BOTH keeps the layers in lockstep. Returns null if no frame
 *  is in the DOM. */
function captureFlipFirsts(rootEl: HTMLElement, sourceId: string): FlipFirst[] | null {
  const els = rootEl.querySelectorAll<HTMLElement>(
    `.leaf-frame[data-cell-id="${cssEscape(sourceId)}"]`,
  );
  if (els.length === 0) return null;
  const out: FlipFirst[] = [];
  els.forEach((el) =>
    out.push({
      el,
      first: el.getBoundingClientRect(),
      positionOnly: el.classList.contains("terminal-surface-frame"),
    }),
  );
  return out;
}

/** LAST + INVERT + PLAY. Measures the committed rect, applies the inverse
 *  translate/scale instantly, then animates back to identity next frame.
 *  Skipped under a reduced-motion preference — the pane simply appears in its
 *  committed slot (no glide), matching the CSS reduced-motion collapse. */
function playFlip({ el, first, positionOnly }: FlipFirst): void {
  if (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  ) {
    return;
  }
  // Defer one frame so the store commit has flushed to the DOM and the
  // pane sits at its LAST (committed) position before we measure.
  requestAnimationFrame(() => {
    const last = el.getBoundingClientRect();
    if (last.width === 0 || last.height === 0) return; // pane gone (e.g. closed)
    const dx = first.left - last.left;
    const dy = first.top - last.top;
    // Surface (xterm) frames glide position-only so glyphs don't shear; the
    // chrome card scales from its lifted size into the committed slot.
    const sx = positionOnly ? 1 : first.width / last.width;
    const sy = positionOnly ? 1 : first.height / last.height;
    // Skip imperceptible deltas — avoids a no-op transition that could fight
    // the next genuine layout change.
    if (
      Math.abs(dx) < 0.5 &&
      Math.abs(dy) < 0.5 &&
      Math.abs(sx - 1) < 0.01 &&
      Math.abs(sy - 1) < 0.01
    ) {
      return;
    }
    // INVERT — put the pane visually back at FIRST. transform-origin top-left
    // so the translate + scale compose cleanly off the rect's corner.
    el.style.transformOrigin = "top left";
    el.style.transition = "none";
    el.style.transform = `translate(${dx}px, ${dy}px) scale(${sx}, ${sy})`;
    // Force a style flush so the browser registers the INVERT before we swap
    // to the PLAY transition (without this the two writes coalesce and no
    // animation runs).
    void el.getBoundingClientRect();
    // PLAY — next frame, ease the transform back to identity.
    requestAnimationFrame(() => {
      el.style.transition = `transform ${FLIP_DURATION_MS}ms ${FLIP_EASE}`;
      el.style.transform = "translate(0, 0) scale(1)";
      const clear = (): void => {
        el.style.transition = "";
        el.style.transform = "";
        el.style.transformOrigin = "";
        el.removeEventListener("transitionend", clear);
      };
      el.addEventListener("transitionend", clear);
      // Safety net: if the transitionend never fires (interrupted by another
      // layout mutation), clear the inline overrides after the duration so
      // the pane doesn't get stuck with a stale inline transform.
      setTimeout(clear, FLIP_DURATION_MS + 60);
    });
  });
}

/** Minimal CSS.escape shim for attribute-selector safety. Pane ids are
 *  app-generated (`cell-N`) so this only guards against an unexpected quote;
 *  prefer the native API when present. */
function cssEscape(value: string): string {
  if (typeof CSS !== "undefined" && typeof CSS.escape === "function") return CSS.escape(value);
  return value.replace(/["\\]/g, "\\$&");
}

// ---- hit-testing ----------------------------------------------------------

function hitTest(
  e: PointerEvent,
  rootEl: HTMLElement,
  sourceId: string,
  cells: readonly HitTestCell[],
  layoutUnit: number,
  prev: {
    targetId: string | RootTargetSentinel | null;
    zone: DropZone | null;
  },
): { targetId: string | RootTargetSentinel | null; zone: DropZone | null } {
  const rootRect = rootEl.getBoundingClientRect();

  // 1) Root-edge check first. If the pointer is within ROOT_ENTER_MARGIN of
  //    the rootEl's outer edge, prefer a root-level drop over a pane-level
  //    drop — matches VSCode's "drag to edit group edge" gesture.
  //    Hysteresis: if we were already on a root-edge zone, stay there until
  //    the pointer passes the EXIT margin. Prevents root↔pane flipping.
  const prevRootZone = prev.targetId === ROOT_TARGET ? prev.zone : null;
  const rootZone = rootEdgeZone(e.clientX, e.clientY, rootRect, prevRootZone);
  if (rootZone) return { targetId: ROOT_TARGET, zone: rootZone };

  // 2) Pane-level hit test against the **snapshot** cell rects, not the
  //    live DOM. The DOM panes are animating under the preview reflow;
  //    hit-testing their getBoundingClientRect would classify the cursor
  //    against moving bounds and flip target on every frame.
  for (const cell of cells) {
    if (cell.id === sourceId) continue;
    const rect = cellToRect(cell, rootRect, layoutUnit);
    if (
      e.clientX >= rect.left &&
      e.clientX < rect.right &&
      e.clientY >= rect.top &&
      e.clientY < rect.bottom
    ) {
      // Hysteresis: carry the previous zone only if it was classified on
      // the *same* target pane. Crossing to a new pane starts fresh.
      const prevZone = prev.targetId === cell.id ? prev.zone : null;
      const zone = paneZone(e.clientX, e.clientY, rect, prevZone);
      return zone === null ? { targetId: null, zone: null } : { targetId: cell.id, zone };
    }
  }

  return { targetId: null, zone: null };
}

/** Convert a cell's layout-unit coords into a pixel-space DOMRect against
 *  the current root container. Called on every pointermove rather than
 *  cached because the root can resize (window resize during drag). */
function cellToRect(cell: HitTestCell, rootRect: DOMRect, unit: number): DOMRect {
  const sx = rootRect.width / unit;
  const sy = rootRect.height / unit;
  return new DOMRect(
    rootRect.left + cell.x * sx,
    rootRect.top + cell.y * sy,
    cell.w * sx,
    cell.h * sy,
  );
}

/**
 * The edge zone of `rect` the pointer is in, or null in the pane's interior
 * (no landing).
 *
 * Edge bands are sized as `min(dim × FRACTION, MAX_PX)` per side, so a large
 * pane's edges stay reachable without claiming most of it.
 *
 * Hysteresis: if `prevZone` is an edge zone on this same target, the
 * classifier sticks with it until the pointer crosses the wider EXIT band
 * (also px-capped). Without this dead band, sub-pixel jitter at the boundary
 * flips the zone every pointermove.
 */
export function paneZone(
  px: number,
  py: number,
  rect: DOMRect,
  prevZone: DropZone | null = null,
): DropZone | null {
  const dLeft = px - rect.left;
  const dRight = rect.right - px;
  const dTop = py - rect.top;
  const dBottom = rect.bottom - py;
  const enterX = Math.min(rect.width * EDGE_ENTER_FRACTION, MAX_EDGE_BAND_PX);
  const enterY = Math.min(rect.height * EDGE_ENTER_FRACTION, MAX_EDGE_BAND_PX);
  const exitX = Math.min(rect.width * EDGE_EXIT_FRACTION, MAX_EDGE_EXIT_PX);
  const exitY = Math.min(rect.height * EDGE_EXIT_FRACTION, MAX_EDGE_EXIT_PX);

  // Hysteresis: stay on the prev edge until the pointer has moved past
  // its (px-capped) EXIT band.
  if (prevZone === "left" && dLeft <= exitX) return "left";
  if (prevZone === "right" && dRight <= exitX) return "right";
  if (prevZone === "top" && dTop <= exitY) return "top";
  if (prevZone === "bottom" && dBottom <= exitY) return "bottom";

  // Fresh classification: the closest edge whose band the cursor is in.
  let best: DropZone | null = null;
  let bestDist = Infinity;
  if (dLeft <= enterX && dLeft < bestDist) {
    best = "left";
    bestDist = dLeft;
  }
  if (dRight <= enterX && dRight < bestDist) {
    best = "right";
    bestDist = dRight;
  }
  if (dTop <= enterY && dTop < bestDist) {
    best = "top";
    bestDist = dTop;
  }
  if (dBottom <= enterY && dBottom < bestDist) {
    best = "bottom";
    bestDist = dBottom;
  }
  return best;
}

/**
 * Root-edge zone if the pointer is within ROOT_ENTER_MARGIN of an outer
 * edge, null otherwise. Hysteresis: once classified on a root edge, the
 * pointer must travel ROOT_EXIT_MARGIN px inward before the classifier
 * releases the zone.
 */
function rootEdgeZone(
  px: number,
  py: number,
  rect: DOMRect,
  prevZone: DropZone | null,
): DropZone | null {
  const dLeft = px - rect.left;
  const dRight = rect.right - px;
  const dTop = py - rect.top;
  const dBottom = rect.bottom - py;
  // Pointer must be inside the root (all d* >= 0) to trigger a root edge.
  if (dLeft < 0 || dRight < 0 || dTop < 0 || dBottom < 0) return null;

  // Stay on the previous root-edge zone until the pointer is ROOT_EXIT_MARGIN
  // away from it. Absorbs jitter at the 72px seam with pane-level hit-testing.
  if (prevZone) {
    const prevDist =
      prevZone === "left"
        ? dLeft
        : prevZone === "right"
          ? dRight
          : prevZone === "top"
            ? dTop
            : dBottom;
    if (prevDist <= ROOT_EXIT_MARGIN) return prevZone;
  }

  const min = Math.min(dLeft, dRight, dTop, dBottom);
  if (min > ROOT_ENTER_MARGIN) return null;
  if (dLeft === min) return "left";
  if (dRight === min) return "right";
  if (dTop === min) return "top";
  return "bottom";
}
