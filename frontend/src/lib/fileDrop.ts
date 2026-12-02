/**
 * Files dropped from Finder onto a terminal pane.
 *
 * The native grid takes the drag (`native/PLAN.md`, contract 7): it draws the
 * hover look on the pane and reports the drop as a `file-drop` grid event,
 * which `lib/nativeGrid.ts` turns into `pasteDroppedPaths` for the session of
 * the tab the pane shows. The webview takes part in no file drag: where the
 * grid does not take one (a web overlay, a dialog), a drop does nothing.
 *
 * Delivers the paths as a *paste event* (via tmux `load-buffer` +
 * `paste-buffer -p`) rather than as raw keystrokes. That gives two things
 * the previous `send-keys` path couldn't:
 *   1. Bracketed-paste wrapping (`ESC[200~ … ESC[201~`) is emitted by tmux
 *      *iff* the pane's foreground app has enabled DECSET 2004. Claude Code,
 *      Codex, OpenCode and `vim` insert-mode all use that signal to treat
 *      the payload as an attachment / paste rather than a run of keystrokes.
 *   2. The payload itself is not shell-escaped when the pane is running a
 *      harness — backslash-space and surrounding quotes would otherwise be
 *      inserted literally into the harness's prompt parser
 *      (anthropics/claude-code #16532, #4705).
 */

import { invoke } from "@tauri-apps/api/core";
import { toast } from "solid-sonner";

import { terminalStore } from "../stores/terminalStore";
import type { AgentKind } from "../stores/agentStore";

export type PasteMode = "harness" | "shell";

/** Map the pane's agent kind to the paste mode the backend expects.
 *  Harnesses (Claude Code / Codex / OpenCode) parse the bracketed paste as
 *  an attachment list; shells and unknown panes want backslash-escaped paths
 *  (no quotes, so the same text is safe in POSIX shells and fish). */
export function pasteModeForKind(kind: AgentKind | undefined): PasteMode {
  if (kind === "claude-code" || kind === "codex" || kind === "opencode") {
    return "harness";
  }
  return "shell";
}

/**
 * Deliver files dropped on `sessionId`'s pane: focus that pane, then paste
 * the paths into the session as one paste event (`terminal_paste_paths`),
 * unquoted for a harness and backslash-escaped for a shell or an unknown kind
 * (`pasteModeForKind` of the session's kind in `terminalStore`). Nothing
 * happens for an empty `paths` or no session. A drop the backend refuses
 * (`invalid:` — too many files, a control or format character in a path) is
 * told in a toast: nothing was pasted.
 */
export function pasteDroppedPaths(sessionId: string, paths: readonly string[]): void {
  if (!sessionId || paths.length === 0) return;
  const kind = terminalStore.byId[sessionId]?.kind;
  const mode = pasteModeForKind(kind);
  window.dispatchEvent(
    new CustomEvent("terminal-focus-requested", {
      detail: { sessionId },
    }),
  );
  void invoke("terminal_paste_paths", {
    sessionId,
    paths: [...paths],
    mode,
  }).catch((e: unknown) => {
    console.error("[fileDrop] terminal_paste_paths failed", e);
    const message = e instanceof Error ? e.message : String(e);
    if (message.startsWith("invalid:")) {
      toast.error("Files not pasted", {
        description: message.slice("invalid:".length).trim(),
      });
    }
  });
}
