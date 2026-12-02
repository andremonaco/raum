/**
 * Shared open/close signal for the `<SpotlightDock>`. ⌘F opens it (in a
 * terminal, ⌘F opens that pane's find box instead); the spotlight renders its
 * own input row and takes focus.
 */

import { createSignal } from "solid-js";

const [open, setOpen] = createSignal(false);

export const spotlightOpen = open;

export function toggleSpotlight(): void {
  setOpen(!open());
}

export function closeSpotlight(): void {
  setOpen(false);
}
