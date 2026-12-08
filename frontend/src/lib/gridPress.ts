/**
 * Presses on the native grid. The grid is drawn above the webview, so a press
 * in a pane (its terminal, header or tabs) never reaches the document, and web
 * UI that closes on a press elsewhere would stay open while the user works in
 * a terminal: Kobalte's popovers listen for a `pointerdown`, and so do the
 * toasts. The grid reports every such press as its `focus` event, and
 * `nativeGrid.ts` passes it on here; whatever should step aside listens.
 */

const listeners = new Set<() => void>();

/** Call `listener` on every press on the native grid. Returns the disposer. */
export function onGridPress(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** The user pressed somewhere on the native grid. */
export function notifyGridPress(): void {
  for (const listener of listeners) listener();
}
