/**
 * Whether doppel's space is shown: the chat filling the grid area in place
 * of the terminals, opened from doppel's tab in the top row, the
 * `open-doppel` shortcut, a toast or a doppel banner. Any navigation back to
 * a project, worktree or pane closes it (`activateView`), and so does a
 * spawn: the new terminal is what the user wants to see then. While it is
 * shown the native grid draws no pane (`nativeGrid.ts`).
 *
 * Its own module, with no imports, so the navigation helper and the native
 * grid can read it without pulling in the rest of doppel.
 */

import { createSignal } from "solid-js";

export interface DoppelInboxState {
  open: boolean;
  /** Put the cursor in the message box (the shortcut does). */
  focusComposer: boolean;
}

const CLOSED_INBOX: DoppelInboxState = {
  open: false,
  focusComposer: false,
};
const [inbox, setInbox] = createSignal<DoppelInboxState>(CLOSED_INBOX);

/** Whether the space is shown, and whether the message box takes the cursor. */
export const doppelInbox = inbox;

/** Whether the space is shown. */
export const doppelSpaceOpen = (): boolean => inbox().open;

export function openDoppelInbox(opts: { focusComposer?: boolean } = {}): void {
  setInbox({ open: true, focusComposer: opts.focusComposer ?? false });
}

export function closeDoppelInbox(): void {
  if (inbox().open) setInbox(CLOSED_INBOX);
}

/** The shortcut and doppel's tab: open it, or go back to the terminals. */
export function toggleDoppelInbox(opts: { focusComposer?: boolean } = {}): void {
  if (inbox().open) closeDoppelInbox();
  else openDoppelInbox(opts);
}
