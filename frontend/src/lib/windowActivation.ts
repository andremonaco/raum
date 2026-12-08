/**
 * Window activation coordinator: what a return to the window costs.
 *
 *   - Blur and hide cost nothing: the terminals are native views outside the
 *     webview, so there is no renderer to suspend, release or rebuild.
 *   - A return is one activation. Native focus and document visibility
 *     arrive separately for the same return; they coalesce into ONE
 *     navigation record and ONE `onAfterUsable`, which runs after the first
 *     usable frame (peripheral refreshes must not compete with it). A return
 *     that hides again before that frame drops its refresh.
 *
 * Everything is injected so the coordinator is testable without Tauri or a
 * real document. There is deliberately no focus callback in the dependency
 * surface: returning to the app must never steal the caret from a search
 * field, editor or modal.
 */

import { invoke } from "@tauri-apps/api/core";

import { beginActivation, finishNavigation, markNavigation } from "./navigationDiagnostics";

/** Native-focus and document-visibility notifications for one return. */
const COALESCE_MS = 250;

export interface WindowActivationDeps {
  /** Wall clock (`Date.now`): a suspended page's monotonic clock may stall. */
  now: () => number;
  isHidden: () => boolean;
  subscribeVisibility: (callback: () => void) => () => void;
  /** Tauri's `onFocusChanged`. May reject (no Tauri host) — that is fine. */
  subscribeNativeFocus: (
    callback: (focused: boolean) => void,
  ) => (() => void) | Promise<() => void>;
  /** First usable frame is on screen: peripheral refresh (status, labels). */
  onAfterUsable: () => void;
  reportPhase?: (phase: string, ms: number) => void;
  /** Run after the first usable frame. Defaults to double-rAF + timeout. */
  afterFrame?: (callback: () => void) => void;
}

/**
 * Two frames of breathing room, raced against a timeout because rAF never
 * fires on a hidden page and jsdom may not schedule it at all — the deferred
 * refresh must never become a stall.
 */
function defaultAfterFrame(callback: () => void): void {
  let done = false;
  const run = (): void => {
    if (done) return;
    done = true;
    callback();
  };
  if (typeof requestAnimationFrame === "function") {
    requestAnimationFrame(() => requestAnimationFrame(run));
  }
  setTimeout(run, 32);
}

/** Best-effort backend log line through `webview_wake_report`. */
function defaultReportPhase(phase: string, ms: number): void {
  void Promise.resolve()
    .then(() => invoke("webview_wake_report", { phase, ms: Math.max(0, Math.round(ms)) }))
    .catch(() => {});
}

export function installWindowActivation(deps: WindowActivationDeps): () => void {
  const afterFrame = deps.afterFrame ?? defaultAfterFrame;
  const reportPhase = deps.reportPhase ?? defaultReportPhase;

  let disposed = false;
  let hidden = deps.isHidden();
  /** Wall time the current hidden stretch began; `null` while visible. */
  let hiddenAtMs: number | null = hidden ? deps.now() : null;
  let nativeFocused = !hidden;
  /** Bumped per activation. Every deferred callback rechecks it. */
  let activationGeneration = 0;
  let lastActivationMs: number | null = null;

  function enterHidden(): void {
    if (disposed || hidden) return;
    hidden = true;
    hiddenAtMs = deps.now();
    // A hide always starts a fresh return: the next visible/focus pair must
    // not be swallowed as a duplicate of the activation that preceded it.
    lastActivationMs = null;
  }

  function activate(): void {
    if (disposed) return;
    const at = deps.now();
    // Second half of a native-focus/document-visible pair for the same return.
    if (lastActivationMs !== null && at - lastActivationMs <= COALESCE_MS) return;
    lastActivationMs = at;
    const wasHidden = hiddenAtMs !== null;
    const elapsedHiddenMs = hiddenAtMs === null ? 0 : Math.max(0, at - hiddenAtMs);
    hidden = false;
    hiddenAtMs = null;
    const claimed = ++activationGeneration;

    const token = beginActivation("native", {});
    markNavigation(token, "focus-ready");
    if (wasHidden) reportPhase("hidden-for", elapsedHiddenMs);

    afterFrame(() => {
      if (disposed) return;
      // Hidden again (or superseded) before the frame landed: drop the refresh.
      if (hidden || claimed !== activationGeneration) {
        finishNavigation(token, "superseded");
        return;
      }
      deps.onAfterUsable();
      finishNavigation(token, "complete");
    });
  }

  function onVisibilityChange(): void {
    if (disposed) return;
    if (deps.isHidden()) enterHidden();
    else activate();
  }

  function onNativeFocus(focused: boolean): void {
    if (disposed || focused === nativeFocused) return;
    nativeFocused = focused;
    if (focused) activate();
  }

  const stopVisibility = deps.subscribeVisibility(onVisibilityChange);
  let stopNativeFocus: (() => void) | undefined;
  // `.then(() => …)` rather than calling it inline: `getCurrentWindow()`
  // throws synchronously outside a Tauri host (browser dev / vitest), and that
  // must not take the whole coordinator down with it.
  void Promise.resolve()
    .then(() => deps.subscribeNativeFocus(onNativeFocus))
    .then((unlisten) => {
      if (disposed) unlisten();
      else stopNativeFocus = unlisten;
    })
    .catch(() => {
      /* no Tauri host (browser dev / tests): visibility alone drives returns */
    });

  return () => {
    disposed = true;
    stopVisibility();
    stopNativeFocus?.();
  };
}
