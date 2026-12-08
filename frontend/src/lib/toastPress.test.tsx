import { afterEach, describe, expect, it, vi } from "vitest";
import { render } from "@solidjs/testing-library";
import { toast, type ToastT } from "solid-sonner";
import { Toaster } from "../components/ui/sonner";
import {
  closeToastsOnPressElsewhere,
  closedByPressElsewhere,
  installToastPressElsewhere,
} from "./toastPress";

const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));

function press(target: Element): void {
  target.dispatchEvent(new Event("pointerdown", { bubbles: true }));
}

/** The ids `toast.dismiss` was asked to close, in order. */
function dismissed() {
  const spy = vi.spyOn(toast, "dismiss");
  return () => spy.mock.calls.map(([id]) => id);
}

let dispose: (() => void) | null = null;

afterEach(() => {
  dispose?.();
  dispose = null;
  vi.restoreAllMocks();
  document.body.innerHTML = "";
});

describe("closeToastsOnPressElsewhere", () => {
  it("closes what informs and keeps what waits for an answer", () => {
    const shown: ToastT[] = [
      { id: "copied" },
      { id: "briefing", duration: 15_000 },
      { id: "blocked", duration: Number.POSITIVE_INFINITY },
      { id: "creating", type: "loading" },
      { id: "fixed", dismissible: false },
    ];
    dispose = installToastPressElsewhere(() => shown);
    const ids = dismissed();

    closeToastsOnPressElsewhere();

    expect(ids()).toEqual(["copied", "briefing"]);
  });

  it("tells an acknowledging toast it was pressed away, once", () => {
    const onDismiss = vi.fn();
    dispose = installToastPressElsewhere(() => [
      { id: "done", onDismiss },
      { id: "merged", onDismiss },
      { id: "saved" },
    ]);
    dismissed();

    closeToastsOnPressElsewhere();

    expect(closedByPressElsewhere("done")).toBe(true);
    expect(closedByPressElsewhere("done")).toBe(false);
    expect(closedByPressElsewhere("merged")).toBe(true);
    // Nothing to ask for a toast without `onDismiss`.
    expect(closedByPressElsewhere("saved")).toBe(false);
  });

  it("closes nothing once the toaster is gone", () => {
    dispose = installToastPressElsewhere(() => [{ id: "copied" }]);
    dispose();
    dispose = null;
    const ids = dismissed();

    closeToastsOnPressElsewhere();

    expect(ids()).toEqual([]);
  });
});

describe("installToastPressElsewhere", () => {
  it("closes the toasts on a press outside them, not on one inside", () => {
    dispose = installToastPressElsewhere(() => [{ id: "copied" }]);
    const toaster = document.createElement("section");
    toaster.setAttribute("data-sonner-toaster", "");
    const button = document.createElement("button");
    toaster.appendChild(button);
    const elsewhere = document.createElement("div");
    document.body.append(toaster, elsewhere);
    const ids = dismissed();

    press(button);
    expect(ids()).toEqual([]);

    press(elsewhere);
    expect(ids()).toEqual(["copied"]);
  });

  it("closes a toast shown again under an id that was closed before", async () => {
    render(() => <Toaster />);
    toast("While you were away", { id: "doppel-briefing" });
    await frame();
    toast.dismiss("doppel-briefing");
    await vi.waitFor(() => expect(document.querySelector("[data-sonner-toast]")).toBeNull());
    // sonner's own list drops this one for good; the toaster shows it.
    toast("While you were away", { id: "doppel-briefing" });
    await frame();
    expect(toast.getToasts()).toEqual([]);
    expect(document.querySelector("[data-sonner-toast]")).not.toBeNull();
    const ids = dismissed();

    press(document.body);

    expect(ids()).toEqual(["doppel-briefing"]);
  });
});
