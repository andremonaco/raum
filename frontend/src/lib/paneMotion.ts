/**
 * Pane entrance marker.
 *
 * A pane that just joined the grid (split, spawn, restore from the dock, undo)
 * gets `.pane-entering` on both of its layers — the chrome `<LeafFrame>` and
 * the `<TerminalSurfaceHost>` — so header and terminal resolve into the slot
 * together while the neighbours glide aside (see `pane-enter` in styles.css).
 *
 * The set is derived by diffing cell ids across layout revisions rather than
 * stamped by each mutation, so every path that adds a pane is covered without
 * the store having to know about presentation.
 */

import { createSignal } from "solid-js";

/** Slightly longer than the `pane-enter` animation so the class never comes
 *  off mid-flight. */
const PANE_ENTER_MS = 340;

/** More new panes than this in one revision is a bulk restore (boot
 *  hydration, a layout preset), not a user adding a pane — those appear in
 *  place instead of all animating at once. */
const MAX_ENTERING_PER_REV = 2;

const [entering, setEntering] = createSignal<ReadonlySet<string>>(new Set());

/** Ids of panes currently playing their entrance. */
export const enteringPaneIds = entering;

/**
 * Returns a tracker to call with the full set of cell ids after each layout
 * change. The first call only records a baseline. `dispose` clears pending
 * timers.
 */
export function createPaneEnterTracker(): {
  update: (ids: readonly string[], animate: boolean) => void;
  dispose: () => void;
} {
  let known: Set<string> | null = null;
  const timers = new Set<ReturnType<typeof setTimeout>>();

  function update(ids: readonly string[], animate: boolean): void {
    const prev = known;
    known = new Set(ids);
    if (!prev || !animate) return;
    const added = ids.filter((id) => !prev.has(id));
    if (added.length === 0 || added.length > MAX_ENTERING_PER_REV) return;

    setEntering((cur) => new Set([...cur, ...added]));
    const timer = setTimeout(() => {
      timers.delete(timer);
      setEntering((cur) => {
        const next = new Set(cur);
        for (const id of added) next.delete(id);
        return next;
      });
    }, PANE_ENTER_MS);
    timers.add(timer);
  }

  function dispose(): void {
    for (const timer of timers) clearTimeout(timer);
    timers.clear();
    setEntering(new Set<string>());
  }

  return { update, dispose };
}
