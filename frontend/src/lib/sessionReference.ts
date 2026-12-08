/**
 * "Copy session reference" — put a pasteable pointer to a pane's harness
 * conversation on the clipboard.
 *
 * The backend builds the text (`raum://<harness>/<id>` plus the two
 * `raum session` commands an agent needs to act on it) and writes it to the
 * clipboard itself; pasting it into another harness lets that agent read this
 * session's messages or message it. Shared by the pane header's link button
 * (native grid), the pane right-click menu and the tab menu.
 */

import { invoke } from "@tauri-apps/api/core";
import { toast } from "solid-sonner";
import type { NativeTerminalAction } from "./nativeGrid";

/**
 * Write text that is still being fetched.
 *
 * WebKit (the macOS webview) only allows a clipboard write while the click
 * that caused it is still being handled; `await`ing the backend first loses
 * that and the write is rejected with `NotAllowedError`. Its documented way
 * around this is to *start* the write synchronously and hand it a promise for
 * the content, which is what `ClipboardItem` accepts. Where that is missing we
 * fall back to fetching first.
 */
export async function writePendingText(text: Promise<string>): Promise<void> {
  if (typeof ClipboardItem !== "undefined" && navigator.clipboard?.write) {
    const blob = text.then((t) => new Blob([t], { type: "text/plain" }));
    await navigator.clipboard.write([new ClipboardItem({ "text/plain": blob })]);
    return;
  }
  await navigator.clipboard.writeText(await text);
}

/** The grid action that confirms a copy on the pane's link button. */
const REFERENCE_COPIED: NativeTerminalAction = "reference-copied";

/**
 * Copy the reference for the session in pane `sessionId`. Resolves `true` when
 * the clipboard was written. Failures are reported to the user here — the
 * common one is a session that has not received its first prompt yet, which
 * has no harness id to reference.
 *
 * The backend writes the clipboard (`session_reference_copy`), so this works
 * from a click the webview never saw (the native grid's header button). A
 * successful copy shows no toast: a tip ("Session link", clipboard icon)
 * flashes under the pane's link button instead (`native_grid_perform`,
 * `reference-copied`; called here rather than through `nativeGridPerform` so
 * this module does not load the grid).
 */
export async function copySessionReference(sessionId: string | null | undefined): Promise<boolean> {
  if (!sessionId) {
    toast.error("Nothing to reference yet", {
      description: "This pane has not started a session.",
    });
    return false;
  }
  try {
    await invoke("session_reference_copy", { sessionId });
  } catch (err) {
    toast.error("Could not copy session reference", {
      description: typeof err === "string" ? err : String(err),
    });
    return false;
  }
  void invoke("native_grid_perform", { sessionId, action: REFERENCE_COPIED }).catch(() => {});
  return true;
}
