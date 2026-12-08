/**
 * §9.7 — sidebar resize handle.
 *
 * Drag the left edge of the terminal grid to resize. Pointer moves are batched by
 * `requestAnimationFrame` so we only push one width into the Solid signal per
 * frame, and the backend `config_set_sidebar_width` invoke is fired exactly
 * once on drag-end (via `onCommit`).
 */

import { Component, onCleanup } from "solid-js";
import { SIDEBAR_MAX_PX, SIDEBAR_MIN_PX } from "./constants";
import type { ResizeHandleProps } from "./types";

export const ResizeHandle: Component<ResizeHandleProps> = (handleProps) => {
  let drag: { pointerId: number; startX: number; startWidth: number; width: number } | null = null;
  let frame: number | null = null;

  const clamp = (width: number) => Math.max(SIDEBAR_MIN_PX, Math.min(SIDEBAR_MAX_PX, width));

  const onPointerDown = (ev: PointerEvent & { currentTarget: HTMLDivElement }) => {
    if (ev.button !== 0 || drag) return;
    ev.preventDefault();
    ev.currentTarget.setPointerCapture(ev.pointerId);
    const width = handleProps.getWidth();
    drag = { pointerId: ev.pointerId, startX: ev.clientX, startWidth: width, width };
    handleProps.onDragChange(true);
  };

  const onPointerMove = (ev: PointerEvent & { currentTarget: HTMLDivElement }) => {
    const active = drag;
    if (!active || active.pointerId !== ev.pointerId) return;
    // The button is up but no `pointerup` came: the release went to the
    // native grid, which lies over the webview right of the handle. Without
    // this the handle would keep the pointer and the sidebar would follow
    // it with no button held. The drag ends at the last width it had.
    if ((ev.buttons & 1) === 0) {
      finishDrag(active.width, true);
      ev.currentTarget.releasePointerCapture?.(ev.pointerId);
      return;
    }
    active.width = clamp(active.startWidth + ev.clientX - active.startX);
    if (frame !== null) return;
    frame = requestAnimationFrame(() => {
      frame = null;
      handleProps.onChange(active.width);
    });
  };

  const finishDrag = (width: number, commit: boolean) => {
    drag = null;
    if (frame !== null) cancelAnimationFrame(frame);
    frame = null;
    handleProps.onChange(width);
    handleProps.onDragChange(false);
    if (commit) handleProps.onCommit(width);
  };

  const onPointerUp = (ev: PointerEvent) => {
    if (drag?.pointerId !== ev.pointerId) return;
    finishDrag(clamp(drag.startWidth + ev.clientX - drag.startX), true);
  };

  const onPointerCancel = (ev: PointerEvent) => {
    if (drag?.pointerId === ev.pointerId) finishDrag(drag.startWidth, false);
  };

  const onKeyDown = (ev: KeyboardEvent) => {
    if (drag || (ev.key !== "ArrowLeft" && ev.key !== "ArrowRight")) return;
    ev.preventDefault();
    const width = clamp(handleProps.getWidth() + (ev.key === "ArrowLeft" ? -16 : 16));
    handleProps.onChange(width);
    handleProps.onCommit(width);
  };

  onCleanup(() => {
    if (drag) finishDrag(drag.startWidth, false);
  });

  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize sidebar"
      aria-valuemin={SIDEBAR_MIN_PX}
      aria-valuemax={SIDEBAR_MAX_PX}
      aria-valuenow={handleProps.getWidth()}
      title="Resize sidebar"
      tabIndex={0}
      class="sidebar-resize-handle focus-ring"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onPointerCancel={onPointerCancel}
      onLostPointerCapture={onPointerCancel}
      onKeyDown={onKeyDown}
    />
  );
};
