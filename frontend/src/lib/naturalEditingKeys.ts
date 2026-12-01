/**
 * macOS text-navigation chords for terminal panes.
 *
 * xterm.js encodes Option+Left as the xterm modifier sequence `CSI 1;3 D`.
 * Nothing on a default macOS setup binds that: zsh, bash and the agent TUIs
 * swallow the part they recognise and print the rest, so Option+Left typed a
 * literal `D`. Native macOS terminals (Terminal.app with "Use Option as Meta",
 * iTerm's "Natural Text Editing", Ghostty's defaults) send the readline/emacs
 * codes instead, which every shell and harness prompt understands. This maps
 * the same chords to the same bytes.
 */
export interface EditingKeyEvent {
  key: string;
  altKey: boolean;
  metaKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
}

/** Option + key → word-wise movement and deletion. */
const OPTION_KEYS: Record<string, string> = {
  ArrowLeft: "\x1bb", // backward-word
  ArrowRight: "\x1bf", // forward-word
  Backspace: "\x1b\x7f", // backward-kill-word
  Delete: "\x1bd", // kill-word
};

/** Command + key → line-wise movement and deletion. */
const COMMAND_KEYS: Record<string, string> = {
  ArrowLeft: "\x01", // beginning-of-line
  ArrowRight: "\x05", // end-of-line
  Backspace: "\x15", // kill line before cursor
};

/**
 * Bytes to send for a macOS editing chord, or `null` when the event is not
 * one (and xterm's own encoding should apply). Only an exact single modifier
 * matches, so app shortcuts such as Cmd+Option+Left are left alone.
 */
export function naturalEditingKeys(ev: EditingKeyEvent, isMac: boolean): string | null {
  if (!isMac || ev.ctrlKey || ev.shiftKey) return null;
  if (ev.altKey && !ev.metaKey) return OPTION_KEYS[ev.key] ?? null;
  if (ev.metaKey && !ev.altKey) return COMMAND_KEYS[ev.key] ?? null;
  return null;
}

export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  return /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent || "");
}
