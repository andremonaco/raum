/**
 * Toasts step aside once the user turns to something else: a press anywhere
 * in the app outside them closes them. On web UI that is a `pointerdown` on
 * the document; on the native grid, whose presses never reach the webview, it
 * is `onGridPress` (`gridPress.ts`).
 *
 * Closed that way a toast ends as if its time had run out. sonner closes a
 * toast in one way only, and that runs its `onDismiss` just as its × does, so
 * a toast whose × acknowledges something (an agent that finished, a pull
 * request event) asks {@link closedByPressElsewhere} first: the press leaves
 * the "Needs you" row alone, like a toast that timed out.
 *
 * Toasts that wait for an answer stay: those without a timer (an agent
 * blocked on a permission, an update ready to install), those still loading,
 * and those that cannot be closed by hand.
 */

import { toast, type ToastT } from "solid-sonner";
import { onGridPress } from "./gridPress";

/** The toasts on screen, as the mounted `<Toaster />` follows them
 *  (`useSonner`). Not `toast.getToasts()`: a toast shown again under an id
 *  that was closed before (the briefing's, an attention key's) stays out of
 *  that list for good. */
let shownToasts: () => readonly ToastT[] = () => [];

/** Toasts a press elsewhere closed whose `onDismiss` has not asked yet. */
const pressedAway = new Set<string | number>();

/** Close every toast that does not wait for an answer. */
export function closeToastsOnPressElsewhere(): void {
  for (const shown of shownToasts()) {
    if (shown.duration === Number.POSITIVE_INFINITY) continue;
    if (shown.type === "loading" || shown.dismissible === false) continue;
    if (shown.onDismiss) pressedAway.add(shown.id);
    toast.dismiss(shown.id);
  }
}

/** Whether toast `id` closed because the user pressed somewhere else, not on
 *  its ×. For its `onDismiss`, which may ask once. */
export function closedByPressElsewhere(id: string | number): boolean {
  return pressedAway.delete(id);
}

/** Close the toasts `shown` lists on any press in the web UI outside them,
 *  and on the grid's presses. Returns the disposer. */
export function installToastPressElsewhere(
  shown: () => readonly ToastT[],
  doc: Document = document,
): () => void {
  shownToasts = shown;
  const onPress = (event: Event) => {
    const target = event.target;
    if (target instanceof Element && target.closest("[data-sonner-toaster]")) return;
    closeToastsOnPressElsewhere();
  };
  // Capture: a press whose handler stops it still means "something else".
  doc.addEventListener("pointerdown", onPress, true);
  const stopGrid = onGridPress(closeToastsOnPressElsewhere);
  return () => {
    doc.removeEventListener("pointerdown", onPress, true);
    stopGrid();
    if (shownToasts === shown) shownToasts = () => [];
  };
}
