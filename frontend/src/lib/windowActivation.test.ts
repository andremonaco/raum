import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn().mockResolvedValue(undefined),
}));

import { installWindowActivation, type WindowActivationDeps } from "./windowActivation";

/** Injected clock and frame queue — no Tauri, no real document. */
function harness(options: { hidden?: boolean } = {}) {
  let now = 0;
  let hidden = options.hidden ?? false;
  const frames: (() => void)[] = [];
  let onVisibility: (() => void) | null = null;
  let onNativeFocus: ((focused: boolean) => void) | null = null;

  const stopVisibility = vi.fn();
  const stopNativeFocus = vi.fn();
  const onAfterUsable = vi.fn();
  const reportPhase = vi.fn<(phase: string, ms: number) => void>();

  const deps: WindowActivationDeps = {
    now: () => now,
    isHidden: () => hidden,
    subscribeVisibility: (callback) => {
      onVisibility = callback;
      return stopVisibility;
    },
    subscribeNativeFocus: (callback) => {
      onNativeFocus = callback;
      return stopNativeFocus;
    },
    onAfterUsable,
    reportPhase,
    afterFrame: (callback) => frames.push(callback),
  };

  const dispose = installWindowActivation(deps);

  return {
    dispose,
    onAfterUsable,
    reportPhase,
    stopVisibility,
    stopNativeFocus,
    advance(ms: number) {
      now += ms;
    },
    runFrames() {
      for (const callback of frames.splice(0)) callback();
    },
    hide() {
      hidden = true;
      onVisibility?.();
    },
    show() {
      hidden = false;
      onVisibility?.();
    },
    focus(focused: boolean) {
      onNativeFocus?.(focused);
    },
    /** The native-focus subscription resolves over a couple of microtasks. */
    async ready() {
      for (let i = 0; i < 4; i += 1) await Promise.resolve();
    },
  };
}

describe("windowActivation", () => {
  it("does nothing for a blur or a hide", async () => {
    const h = harness();
    await h.ready();

    h.focus(false);
    h.hide();
    h.hide();
    h.runFrames();

    expect(h.onAfterUsable).not.toHaveBeenCalled();
    expect(h.reportPhase).not.toHaveBeenCalled();
  });

  it("refreshes after the first usable frame of a return, and logs how long it was hidden", () => {
    const h = harness();

    h.hide();
    h.advance(30_000);
    h.show();
    expect(h.reportPhase).toHaveBeenCalledWith("hidden-for", 30_000);
    expect(h.onAfterUsable).not.toHaveBeenCalled();

    h.runFrames();
    expect(h.onAfterUsable).toHaveBeenCalledTimes(1);
  });

  it("measures a hide that began before it was installed", () => {
    const h = harness({ hidden: true });

    h.advance(2_000);
    h.show();

    expect(h.reportPhase).toHaveBeenCalledWith("hidden-for", 2_000);
  });

  it("cancels the deferred refresh when the window hides again first", () => {
    const h = harness();

    h.hide();
    h.advance(100);
    h.show();
    h.hide();
    h.runFrames();

    expect(h.onAfterUsable).not.toHaveBeenCalled();
  });

  it("counts a native focus and a document-visible for one return once", async () => {
    const h = harness();
    await h.ready();

    h.focus(false);
    h.hide();
    h.advance(1_000);
    h.show();
    h.advance(10);
    h.focus(true);
    h.runFrames();

    expect(h.onAfterUsable).toHaveBeenCalledTimes(1);
  });

  it("counts one return when the native focus lands before the visibility event", async () => {
    const h = harness();
    await h.ready();

    h.focus(false);
    h.hide();
    h.advance(1_000);
    h.focus(true);
    h.advance(10);
    h.show();
    h.runFrames();

    expect(h.onAfterUsable).toHaveBeenCalledTimes(1);
  });

  it("still activates a second return that follows closely after the first", () => {
    const h = harness();

    h.hide();
    h.advance(50);
    h.show();
    h.runFrames();
    h.advance(50);
    h.hide();
    h.advance(50);
    h.show();
    h.runFrames();

    // The coalescing window must not swallow a genuine second return that
    // happens to be within 250 ms.
    expect(h.onAfterUsable).toHaveBeenCalledTimes(2);
  });

  it("fires nothing after disposal, including already-queued callbacks", async () => {
    const h = harness();

    h.hide();
    h.advance(100);
    h.show();
    h.dispose();
    // Native unsubscribe resolves over a couple of microtasks.
    await h.ready();

    h.runFrames();
    h.show();
    h.focus(true);

    expect(h.onAfterUsable).not.toHaveBeenCalled();
    expect(h.stopVisibility).toHaveBeenCalled();
    expect(h.stopNativeFocus).toHaveBeenCalled();
  });

  it("never touches DOM focus on return", () => {
    const input = document.createElement("input");
    document.body.append(input);
    input.focus();
    const h = harness();

    h.hide();
    h.advance(1_000);
    h.show();
    h.runFrames();

    expect(document.activeElement).toBe(input);
    input.remove();
  });
});
