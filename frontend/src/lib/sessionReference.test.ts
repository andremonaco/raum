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

import { copySessionReference } from "./sessionReference";

const REFERENCE = "raum://codex/abc (Codex session in raum — read it with …)";

describe("copySessionReference", () => {
  const writeText = vi.fn();

  beforeEach(() => {
    invoke.mockReset();
    toastSuccess.mockReset();
    toastError.mockReset();
    writeText.mockReset();
    writeText.mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
  });

  it("writes the backend's reference text to the clipboard", async () => {
    invoke.mockResolvedValue(REFERENCE);

    await expect(copySessionReference("raum-codex-1")).resolves.toBe(true);

    expect(invoke).toHaveBeenCalledWith("session_reference", { sessionId: "raum-codex-1" });
    expect(writeText).toHaveBeenCalledWith(REFERENCE);
    expect(toastSuccess).toHaveBeenCalledTimes(1);
    expect(toastError).not.toHaveBeenCalled();
  });

  it("shows the backend's reason and leaves the clipboard alone when there is no id yet", async () => {
    invoke.mockRejectedValue(
      "This session has no id yet. Send it a first prompt, then copy again.",
    );

    await expect(copySessionReference("raum-codex-1")).resolves.toBe(false);

    expect(writeText).not.toHaveBeenCalled();
    expect(toastSuccess).not.toHaveBeenCalled();
    expect(toastError).toHaveBeenCalledWith(
      "Could not copy session reference",
      expect.objectContaining({ description: expect.stringContaining("first prompt") }),
    );
  });

  it("does not claim success when the clipboard write fails", async () => {
    invoke.mockResolvedValue(REFERENCE);
    writeText.mockRejectedValue(new Error("denied"));

    await expect(copySessionReference("raum-codex-1")).resolves.toBe(false);

    expect(toastSuccess).not.toHaveBeenCalled();
    expect(toastError).toHaveBeenCalledTimes(1);
  });

  describe("where ClipboardItem is available (WebKit)", () => {
    const write = vi.fn();

    class FakeClipboardItem {
      constructor(readonly items: Record<string, Promise<Blob>>) {}
    }

    beforeEach(() => {
      write.mockReset();
      // Like the real API, the write settles with its content promise.
      write.mockImplementation(async (items: FakeClipboardItem[]) => {
        await items[0].items["text/plain"];
      });
      vi.stubGlobal("ClipboardItem", FakeClipboardItem);
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { write, writeText },
      });
    });

    afterEach(() => {
      vi.unstubAllGlobals();
    });

    it("starts the clipboard write inside the click, before the backend answers", async () => {
      let answer: (text: string) => void = () => {};
      invoke.mockReturnValue(new Promise<string>((resolve) => (answer = resolve)));

      const done = copySessionReference("raum-codex-1");

      // Still synchronous with the click: WebKit rejects a write that begins
      // after an await.
      expect(write).toHaveBeenCalledTimes(1);
      expect(toastSuccess).not.toHaveBeenCalled();

      answer(REFERENCE);
      await expect(done).resolves.toBe(true);

      const item = write.mock.calls[0][0][0] as FakeClipboardItem;
      await expect((await item.items["text/plain"]).text()).resolves.toBe(REFERENCE);
      expect(writeText).not.toHaveBeenCalled();
      expect(toastSuccess).toHaveBeenCalledTimes(1);
    });

    it("reports the backend's reason, not a clipboard error, when there is no id yet", async () => {
      invoke.mockRejectedValue(
        "This session has no id yet. Send it a first prompt, then copy again.",
      );

      await expect(copySessionReference("raum-codex-1")).resolves.toBe(false);

      expect(toastSuccess).not.toHaveBeenCalled();
      expect(toastError).toHaveBeenCalledWith(
        "Could not copy session reference",
        expect.objectContaining({ description: expect.stringContaining("first prompt") }),
      );
    });

    it("reports a clipboard refusal as such", async () => {
      invoke.mockResolvedValue(REFERENCE);
      write.mockRejectedValue(new Error("NotAllowedError"));

      await expect(copySessionReference("raum-codex-1")).resolves.toBe(false);

      expect(toastError).toHaveBeenCalledWith(
        "Could not copy session reference",
        expect.objectContaining({ description: expect.stringContaining("Clipboard write failed") }),
      );
    });
  });

  it("does not call the backend for a pane without a session", async () => {
    await expect(copySessionReference(undefined)).resolves.toBe(false);

    expect(invoke).not.toHaveBeenCalled();
    expect(toastError).toHaveBeenCalledTimes(1);
  });
});
