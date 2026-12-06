import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
const toastSuccess = vi.fn();
const toastError = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("solid-sonner", () => ({
  toast: {
    success: (...args: unknown[]) => toastSuccess(...args),
    error: (...args: unknown[]) => toastError(...args),
  },
}));

import { copySessionReference, writePendingText } from "./sessionReference";

describe("copySessionReference", () => {
  beforeEach(() => {
    invoke.mockReset();
    toastSuccess.mockReset();
    toastError.mockReset();
  });

  it("has the backend put the reference on the clipboard, confirmed on the link button", async () => {
    invoke.mockResolvedValue(undefined);

    await expect(copySessionReference("raum-codex-1")).resolves.toBe(true);

    expect(invoke.mock.calls).toEqual([
      ["session_reference_copy", { sessionId: "raum-codex-1" }],
      ["native_grid_perform", { sessionId: "raum-codex-1", action: "reference-copied" }],
    ]);
    // The button's check is the confirmation, not a toast.
    expect(toastSuccess).not.toHaveBeenCalled();
    expect(toastError).not.toHaveBeenCalled();
  });

  it("still reports the copy when the grid does not draw the session", async () => {
    invoke.mockImplementation(async (command: string) => {
      if (command === "native_grid_perform") throw "not-native: session raum-codex-1";
    });

    await expect(copySessionReference("raum-codex-1")).resolves.toBe(true);

    expect(toastError).not.toHaveBeenCalled();
  });

  it("shows the backend's reason when the session cannot be referenced", async () => {
    invoke.mockRejectedValue(
      "This session has no id yet. Send a prompt and wait for the turn to finish, then copy again.",
    );

    await expect(copySessionReference("raum-codex-1")).resolves.toBe(false);

    expect(invoke).not.toHaveBeenCalledWith("native_grid_perform", expect.anything());
    expect(toastError).toHaveBeenCalledWith(
      "Could not copy session reference",
      expect.objectContaining({ description: expect.stringContaining("turn to finish") }),
    );
  });

  it("does not call the backend for a pane without a session", async () => {
    await expect(copySessionReference(undefined)).resolves.toBe(false);

    expect(invoke).not.toHaveBeenCalled();
    expect(toastError).toHaveBeenCalledTimes(1);
  });
});

describe("writePendingText", () => {
  const writeText = vi.fn();
  const write = vi.fn();

  class FakeClipboardItem {
    constructor(readonly items: Record<string, Promise<Blob>>) {}
  }

  beforeEach(() => {
    writeText.mockReset();
    writeText.mockResolvedValue(undefined);
    write.mockReset();
    // Like the real API, the write settles with its content promise.
    write.mockImplementation(async (items: FakeClipboardItem[]) => {
      await items[0].items["text/plain"];
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("starts the write before the text is there where ClipboardItem exists (WebKit)", async () => {
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { write, writeText },
    });
    let answer: (text: string) => void = () => {};

    const done = writePendingText(new Promise<string>((resolve) => (answer = resolve)));

    // Still synchronous with the click: WebKit rejects a write that begins
    // after an await.
    expect(write).toHaveBeenCalledTimes(1);
    answer("all of it");
    await done;
    const item = write.mock.calls[0][0][0] as FakeClipboardItem;
    await expect((await item.items["text/plain"]).text()).resolves.toBe("all of it");
    expect(writeText).not.toHaveBeenCalled();
  });

  it("fetches first and writes the text where ClipboardItem is missing", async () => {
    vi.stubGlobal("ClipboardItem", undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });

    await writePendingText(Promise.resolve("all of it"));

    expect(writeText).toHaveBeenCalledWith("all of it");
  });

  it("rejects when the text could not be produced", async () => {
    vi.stubGlobal("ClipboardItem", FakeClipboardItem);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { write, writeText },
    });

    await expect(writePendingText(Promise.reject(new Error("capture failed")))).rejects.toThrow(
      "capture failed",
    );
  });
});
