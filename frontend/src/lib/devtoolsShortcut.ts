/**
 * Keyboard fallback for opening the WebView devtools.
 *
 * We globally suppress the native right-click menu, which also removes the
 * built-in "Inspect Element" path. To keep the inspector reachable we listen
 * for the conventional shortcut, ⌘ + ⌥ + I, and invoke a Tauri command that
 * calls `WebviewWindow::open_devtools()` on the Rust side.
 *
 * No-op outside a Tauri host (e.g. browser dev server).
 */

import { invoke } from "@tauri-apps/api/core";

export function installDevtoolsShortcut(): () => void {
  const handler = (e: KeyboardEvent): void => {
    // Match on `code` so layout-independent: "KeyI" fires regardless of
    // locale or active keyboard layout.
    if (e.code !== "KeyI") return;
    if (!(e.metaKey && e.altKey && !e.ctrlKey && !e.shiftKey)) return;
    e.preventDefault();
    void invoke("open_devtools").catch((err) => {
      console.warn("open_devtools invoke failed", err);
    });
  };
  window.addEventListener("keydown", handler);
  return () => window.removeEventListener("keydown", handler);
}
