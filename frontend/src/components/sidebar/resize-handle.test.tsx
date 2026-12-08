import { fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { ResizeHandle } from "./resize-handle";

function renderHandle() {
  const [width, setWidth] = createSignal(280);
  const onCommit = vi.fn();
  render(() => (
    <ResizeHandle
      getWidth={width}
      onChange={setWidth}
      onCommit={onCommit}
      onDragChange={() => {}}
    />
  ));
  const handle = screen.getByRole("separator", { name: "Resize sidebar" });
  const capture = vi.fn();
  Object.defineProperty(handle, "setPointerCapture", { value: capture });
  return { handle, capture, width, onCommit };
}

function pointer(handle: HTMLElement, type: string, clientX: number, buttons = 1) {
  fireEvent(
    handle,
    Object.assign(new MouseEvent(type, { bubbles: true, clientX, buttons }), { pointerId: 1 }),
  );
}

describe("sidebar resize handle", () => {
  it("captures the pointer, follows its movement, and persists the release width", async () => {
    const { handle, capture, width, onCommit } = renderHandle();
    pointer(handle, "pointerdown", 290);
    expect(capture).toHaveBeenCalledWith(1);

    pointer(handle, "pointermove", 340);
    await waitFor(() => expect(width()).toBe(330));
    expect(onCommit).not.toHaveBeenCalled();

    pointer(handle, "pointerup", 250);
    pointer(handle, "lostpointercapture", 250);
    expect(width()).toBe(240);
    expect(onCommit).toHaveBeenCalledExactlyOnceWith(240);
  });

  it("ends the drag at its last width when the release never arrived", async () => {
    const { handle, width, onCommit } = renderHandle();
    pointer(handle, "pointerdown", 290);
    pointer(handle, "pointermove", 340);
    await waitFor(() => expect(width()).toBe(330));

    // The pointer comes back with no button held: the release was lost.
    pointer(handle, "pointermove", 200, 0);
    expect(width()).toBe(330);
    expect(onCommit).toHaveBeenCalledExactlyOnceWith(330);

    pointer(handle, "pointermove", 100, 0);
    expect(width()).toBe(330);
  });

  it("restores the original width on cancellation and supports arrow keys", async () => {
    const { handle, width, onCommit } = renderHandle();
    pointer(handle, "pointerdown", 290);
    pointer(handle, "pointermove", 30);
    await waitFor(() => expect(width()).toBe(160));
    pointer(handle, "pointercancel", 30);
    expect(width()).toBe(280);
    expect(onCommit).not.toHaveBeenCalled();

    fireEvent.keyDown(handle, { key: "ArrowRight" });
    expect(handle).toHaveAttribute("aria-valuenow", "296");
    expect(onCommit).toHaveBeenCalledExactlyOnceWith(296);
  });
});
