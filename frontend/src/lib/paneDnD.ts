/**
 * Pane drag and drop: the layout preview a drag shows before it lands.
 *
 * The native grid (`lib/nativeGrid.ts`) runs the pointer drag of panes and
 * tabs and reports the zone it settles on. The web grid shows that landing:
 * `setExternalDragPreview` / `clearExternalDragPreview` set it, and the grid
 * projects `previewLayout` of it, so the panes reflow into the would-be layout
 * before the drop commits.
 *
 * Root-edge drops: the target is `ROOT_TARGET` with a directional zone; the
 * drop maps that to `movePaneToRootEdge`.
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
 * Show `preview` for the native grid's drag: the grid then projects that
 * landing. Each call restarts the `EXTERNAL_PREVIEW_TIMEOUT_MS` watchdog; a
 * call with the landing already shown does nothing else (no signal change, so
 * nothing recomputes). The preview ends with `clearExternalDragPreview`, the
 * watchdog, or the next pointer press in the webview. Nothing else changes: no
 * listeners besides that one press listener while the preview shows.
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

/** The landing the grid previews right now, if a drag shows one. Reactive. */
export function externalDragPreview(): DragPreview | null {
  return externalPreview();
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
