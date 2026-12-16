import { createEffect, createRoot } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { followToastHeight } from "./toastHeight";

describe("followToastHeight", () => {
  afterEach(() => vi.unstubAllGlobals());

  function stubObserver() {
    const state = { resize: () => {}, disconnected: false };
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(cb: () => void) {
          state.resize = cb;
        }
        observe() {}
        disconnect() {
          state.disconnected = true;
        }
      },
    );
    return state;
  }

  it("makes the measuring effect run again when the content changes size", () => {
    const observer = stubObserver();
    const el = document.createElement("div");
    document.body.append(el);
    let runs = 0;
    const dispose = createRoot((dispose) => {
      const height = followToastHeight();
      height.observe(el);
      createEffect(() => {
        expect(height.remeasure()).toBeNull();
        runs += 1;
      });
      return dispose;
    });
    expect(runs).toBe(1);
    observer.resize();
    expect(runs).toBe(2);

    // The copy sonner builds but never shows must not count.
    el.remove();
    observer.resize();
    expect(runs).toBe(2);

    dispose();
    expect(observer.disconnected).toBe(true);
  });
});
