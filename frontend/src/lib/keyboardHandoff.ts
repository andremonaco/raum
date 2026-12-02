/**
 * One rule for the keyboard between the native grid's terminals and the web.
 *
 * A grid terminal holds the keyboard while the webview is not first
 * responder. DOM focus moved by code (a dialog's autofocused field, a menu
 * focusing itself) does not make the webview first responder, so without
 * this the keys would still go to the terminal: open the Create worktree
 * dialog with ⌘⇧N from a harness and type, and the harness's prompt gets the
 * text and the Enter.
 *
 *   - When a web element that takes keys (`takesKeys`) gains focus while a
 *     grid terminal holds the keyboard, the webview takes it (`blur`).
 *   - When that element blurs or goes away and nothing else that takes keys
 *     has focus, the keyboard goes back to the focused pane's terminal.
 *
 * Only a hand-off this module made is undone: a web element the user clicked
 * (the click already made the webview first responder) keeps the keyboard
 * after it closes, as before. An action that hands the keyboard to the grid
 * itself (the native rename editor) ends the hand-off with
 * `releaseKeyboardHandoff`.
 *
 * Whether the webview is first responder: WebKit fires `blur` on the window
 * when it stops being one (a grid terminal took the keyboard) and `focus`
 * when it is one again. `document.hasFocus()` does not follow that.
 */
import { untrack } from "solid-js";

import { activeSessionForCell } from "../components/terminal-grid/review-spawn";
import { focusedPaneId } from "../stores/runtimeLayoutStore";
import { isNativeBodySession, nativeGridActive, nativeGridPerform } from "./nativeGrid";

let webviewHasKeyboard = true;
/** The element the hand-off is for, while the webview holds the keyboard
 *  because of it. */
let handedTo: Element | null = null;
let removal: MutationObserver | null = null;
let settleTimer: ReturnType<typeof setTimeout> | null = null;

/** Whether a grid terminal holds the keyboard. */
function gridHoldsKeyboard(): boolean {
  return untrack(nativeGridActive) && !webviewHasKeyboard;
}

const KEYLESS_INPUTS = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

/** Whether `element` takes keys: a field you type into, or anything in a
 *  dialog or a menu (their buttons answer Enter, Escape and the arrows). */
function takesKeys(element: Element | null): boolean {
  if (!(element instanceof HTMLElement)) return false;
  if (
    element.closest('[role="dialog"], [role="alertdialog"], [role="menu"], [aria-modal="true"]')
  ) {
    return true;
  }
  if (element.closest('[contenteditable]:not([contenteditable="false"])')) return true;
  if (element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement) {
    return !element.disabled;
  }
  return (
    element instanceof HTMLInputElement && !element.disabled && !KEYLESS_INPUTS.has(element.type)
  );
}

/** The focused pane's session, when the grid draws it. */
function focusedNativeSession(): string | null {
  const session = activeSessionForCell(untrack(focusedPaneId) ?? "");
  return session && isNativeBodySession(session) ? session : null;
}

function watch(element: Element): void {
  handedTo = element;
  if (removal || typeof MutationObserver === "undefined") return;
  // A focused element that is removed (a dialog closing) fires no `focusout`.
  removal = new MutationObserver(() => {
    if (handedTo && !handedTo.isConnected) scheduleSettle();
  });
  removal.observe(document.body, { childList: true, subtree: true });
}

/** End the hand-off without giving the keyboard back. */
export function releaseKeyboardHandoff(): void {
  handedTo = null;
  removal?.disconnect();
  removal = null;
  if (settleTimer !== null) clearTimeout(settleTimer);
  settleTimer = null;
}

/** Once focus has moved on: keep the hand-off for another element that takes
 *  keys, else give the keyboard back to the focused pane's terminal. */
function settle(): void {
  settleTimer = null;
  if (!handedTo) return;
  const active = document.activeElement;
  if (active && active !== document.body && takesKeys(active)) {
    handedTo = active;
    return;
  }
  releaseKeyboardHandoff();
  const session = focusedNativeSession();
  if (session) nativeGridPerform(session, "focus");
}

function scheduleSettle(): void {
  if (settleTimer !== null) return;
  // After the focus change in progress: `focusin` of the next element comes
  // after this `focusout`.
  settleTimer = setTimeout(settle, 0);
}

function onFocusIn(event: FocusEvent): void {
  const target = event.target instanceof Element ? event.target : null;
  if (!takesKeys(target) || !target) return;
  if (handedTo) {
    handedTo = target;
    return;
  }
  if (!gridHoldsKeyboard()) return;
  // `blur` must name a session the grid draws; it moves the keyboard off
  // whichever of its terminals holds it.
  const session = focusedNativeSession();
  if (!session) return;
  nativeGridPerform(session, "blur");
  watch(target);
}

function onFocusOut(): void {
  if (handedTo) scheduleSettle();
}

function onWindowFocus(event: FocusEvent): void {
  webviewHasKeyboard = event.type === "focus";
}

/** Follow the keyboard and apply the rule; returns the uninstall. */
export function installKeyboardHandoff(): () => void {
  webviewHasKeyboard = document.hasFocus();
  // An element's `focus` / `blur` does not bubble: only the window's own
  // reach these two.
  window.addEventListener("focus", onWindowFocus);
  window.addEventListener("blur", onWindowFocus);
  document.addEventListener("focusin", onFocusIn);
  document.addEventListener("focusout", onFocusOut);
  return () => {
    window.removeEventListener("focus", onWindowFocus);
    window.removeEventListener("blur", onWindowFocus);
    document.removeEventListener("focusin", onFocusIn);
    document.removeEventListener("focusout", onFocusOut);
    releaseKeyboardHandoff();
  };
}
