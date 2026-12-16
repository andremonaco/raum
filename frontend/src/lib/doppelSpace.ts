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

// ── The project the chat is narrowed to ───────────────────────────────
// The chat speaks for every project; the user can narrow it to one, to read
// all of that project in one place. Kept while raum runs, across openings
// of the space, never saved.

const [chatProject, setChatProject] = createSignal<string | null>(null);

/** The project the chat shows alone, or `null` for every project. */
export const doppelChatProject = chatProject;

/** Show one project alone in the chat, or every project with `null`. */
export function showDoppelProject(slug: string | null): void {
  setChatProject(slug);
}

/** Whether the space is shown, and whether the message box takes the cursor. */
export const doppelInbox = inbox;

/** Whether the space is shown. */
export const doppelSpaceOpen = (): boolean => inbox().open;

/** `about`: what a toast or banner opens it for, one project or `"all"`.
 *  The chat is never narrowed to another project than that. */
export function openDoppelInbox(
  opts: { focusComposer?: boolean; about?: { project: string } | "all" } = {},
): void {
  const about = opts.about;
  const narrowed = chatProject();
  if (about && narrowed !== null && (about === "all" || about.project !== narrowed)) {
    setChatProject(null);
  }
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

// ── doppel's panel in the sidebar ─────────────────────────────────────
// While the space is shown, doppel's panel (doppel large, what waits for the
// user, the projects, what doppel does) takes the left sidebar in place of
// the worktrees. The chat asks for it while it is mounted; the expanded
// sidebar answers with the element to draw it into. Collapsed or hidden,
// there is none, and the chat's header says the same in short.

const [railAsks, setRailAsks] = createSignal(0);
const [railHost, setRailHost] = createSignal<HTMLElement | null>(null);

/** Whether the sidebar should hold doppel's panel instead of the worktrees. */
export const doppelRailWanted = (): boolean => inbox().open && railAsks() > 0;

/** Where doppel's panel is drawn, or `null` for the chat's own header. */
export const doppelRailHost = railHost;

/** The chat asks for the sidebar; call what it returns when it goes. */
export function askDoppelRail(): () => void {
  setRailAsks((n) => n + 1);
  let released = false;
  return () => {
    if (released) return;
    released = true;
    setRailAsks((n) => n - 1);
  };
}

/** The sidebar offers its element, or takes it back with `null`. */
export function setDoppelRailHost(el: HTMLElement | null): void {
  setRailHost(el);
}
