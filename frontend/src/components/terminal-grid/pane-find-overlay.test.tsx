import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createSignal } from "solid-js";

import { PaneFindOverlay, type PaneNativeSearch } from "./pane-find-overlay";

/**
 * The in-pane find box drives the pane's native terminal's search
 * (`native/PLAN.md`, contract 7) and offers no option that search lacks.
 */

/** Drain the 150 ms search debounce and the focus frame. */
async function settle(ms = 200): Promise<void> {
  await vi.advanceTimersByTimeAsync(ms);
}

function inputOf(box: HTMLElement): HTMLInputElement {
  return box.querySelector("input") as HTMLInputElement;
}

function type(box: HTMLElement, value: string): void {
  fireEvent.input(inputOf(box), { target: { value } });
}

describe("PaneFindOverlay", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) =>
      setTimeout(() => cb(0), 0),
    );
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  describe("over a native terminal", () => {
    function fakeNative() {
      const [result, setResult] = createSignal<{
        total: number;
        index: number;
        query?: string;
        jump?: number;
      } | null>(null);
      const run = vi.fn<PaneNativeSearch["run"]>();
      const native: PaneNativeSearch = { run, result };
      return { native, run, setResult };
    }

    function renderNative(native: PaneNativeSearch) {
      const [open, setOpen] = createSignal(true);
      const onClose = vi.fn(() => setOpen(false));
      const result = render(() => (
        <>{open() ? <PaneFindOverlay search={native} onClose={onClose} /> : null}</>
      ));
      return { ...result, box: () => result.getByTestId("pane-find-overlay"), onClose, setOpen };
    }

    it("offers no case toggle, since the native search has none", () => {
      const { native } = fakeNative();
      const { queryByLabelText, getByLabelText } = renderNative(native);
      expect(queryByLabelText("Match case")).toBeNull();
      // Its search runs from the newest match up: up is older, down newer.
      expect(getByLabelText("Older match").getAttribute("title")).toBe("Older match (Enter)");
      expect(getByLabelText("Newer match").getAttribute("title")).toBe("Newer match (Shift+Enter)");
    });

    it("starts a search per edit, debounced, and steps older and newer", async () => {
      const { native, run } = fakeNative();
      const { box, getByLabelText } = renderNative(native);

      type(box(), "ne");
      type(box(), "needle");
      await settle();
      expect(run.mock.calls).toEqual([["needle", 0]]);

      fireEvent.keyDown(inputOf(box()), { key: "Enter" });
      fireEvent.keyDown(inputOf(box()), { key: "Enter", shiftKey: true });
      fireEvent.click(getByLabelText("Older match"));
      fireEvent.click(getByLabelText("Newer match"));
      expect(run.mock.calls.slice(1)).toEqual([
        ["needle", 1],
        ["needle", -1],
        ["needle", 1],
        ["needle", -1],
      ]);
    });

    it("starts the search when Enter beats the debounce", async () => {
      const { native, run } = fakeNative();
      const { box } = renderNative(native);

      type(box(), "needle");
      fireEvent.keyDown(inputOf(box()), { key: "Enter" });
      await settle();
      // One new search, no stray step and no trailing debounced run.
      expect(run.mock.calls).toEqual([["needle", 0]]);
    });

    it("shows the count of its own search only", async () => {
      const { native, setResult } = fakeNative();
      // A result standing from a search the box did not run (a search jump).
      setResult({ total: 9, index: 0 });
      const { box } = renderNative(native);

      type(box(), "needle");
      expect(box().textContent).not.toContain("1/9");
      await settle();
      // Ran now; the terminal's answer is what shows.
      setResult({ total: 4, index: 2 });
      expect(box().textContent).toContain("3/4");
      setResult({ total: 0, index: -1 });
      expect(box().textContent).toContain("0/0");
      expect(inputOf(box()).className).toContain("text-destructive");
    });

    it("never shows an answer to another query as its own", async () => {
      const { native, setResult } = fakeNative();
      const { box } = renderNative(native);
      type(box(), "needle");
      await settle();
      // A late answer to a query the terminal ran before, not this box's.
      setResult({ total: 5, index: 0, query: "other" });
      expect(box().textContent).not.toContain("1/5");
      setResult({ total: 5, index: 1, query: "needle" });
      expect(box().textContent).toContain("2/5");
    });

    it("takes a dock jump's query over and searches it as its own", async () => {
      const { native, run, setResult } = fakeNative();
      const { box } = renderNative(native);
      type(box(), "needle");
      await settle();
      setResult({ total: 4, index: 0, query: "needle" });
      expect(box().textContent).toContain("1/4");

      // A dock jump landed in this pane on another query.
      setResult({ total: 2, index: 0, query: "panic", jump: 1 });
      expect(inputOf(box()).value).toBe("panic");
      // Searched once, as the box's own, at the newest match (where the
      // jump landed) — not a second time by the debounce.
      await settle();
      expect(run.mock.calls).toEqual([
        ["needle", 0],
        ["panic", 0],
      ]);
      // The box's own answer is what shows.
      setResult({ total: 2, index: 0, query: "panic" });
      expect(box().textContent).toContain("1/2");

      // A jump on the query the box already shows: taken over too, so the
      // jump's timed clear never runs under the box.
      setResult({ total: 2, index: 0, query: "panic", jump: 2 });
      expect(run.mock.calls.at(-1)).toEqual(["panic", 0]);
      expect(run).toHaveBeenCalledTimes(3);
      // Typing on afterwards works as before.
      type(box(), "panics");
      await settle();
      expect(run.mock.calls.at(-1)).toEqual(["panics", 0]);
    });

    it("leaves a dock jump that ran before it opened alone", async () => {
      const { native, run, setResult } = fakeNative();
      // A jump landed in the pane just before the box opened.
      setResult({ total: 2, index: 0, query: "panic", jump: 1 });
      const { box } = renderNative(native);
      await settle();
      // The box starts empty and searches nothing: the jump ends on its own.
      expect(inputOf(box()).value).toBe("");
      expect(run).not.toHaveBeenCalled();
      // A recount of that jump's search is still the jump's.
      setResult({ total: 3, index: 0, query: "panic", jump: 1 });
      await settle();
      expect(inputOf(box()).value).toBe("");
      expect(run).not.toHaveBeenCalled();

      // A jump made while the box is open is taken over.
      setResult({ total: 1, index: 0, query: "error", jump: 2 });
      expect(inputOf(box()).value).toBe("error");
      await settle();
      expect(run.mock.calls).toEqual([["error", 0]]);
    });

    it("clears its search when the query is emptied and when it closes", async () => {
      const { native, run } = fakeNative();
      const { box, queryByTestId } = renderNative(native);
      // Nothing searched yet: emptying is not a clear.
      type(box(), "x");
      type(box(), "");
      await settle();
      expect(run).not.toHaveBeenCalled();

      type(box(), "needle");
      await settle();
      type(box(), "");
      await settle();
      expect(run.mock.calls).toEqual([
        ["needle", 0],
        ["", 0],
      ]);

      type(box(), "again");
      await settle();
      fireEvent.keyDown(inputOf(box()), { key: "Escape" });
      expect(queryByTestId("pane-find-overlay")).toBeNull();
      expect(run.mock.calls.at(-1)).toEqual(["", 0]);
    });

    it("leaves the native search alone when it closes without having searched", () => {
      const { native, run } = fakeNative();
      const { setOpen } = renderNative(native);
      setOpen(false);
      expect(run).not.toHaveBeenCalled();
    });
  });
});
