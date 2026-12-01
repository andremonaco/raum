import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

const countScopedMock = vi.fn();

vi.mock("./navigationDiagnostics", () => ({
  countScoped: (...args: unknown[]) => countScopedMock(...args),
}));

import {
  __resetSnapshotSerializeStatsForTests,
  cancelTerminalSnapshotPersist,
  flushAllTerminalSnapshotsNow,
  loadTerminalSnapshotBytes,
  moveTerminalSnapshot,
  persistTerminalSnapshot,
  scheduleTerminalSnapshotPersist,
  serializeTerminalSnapshot,
  snapshotSerializeStats,
  type SnapshotSource,
} from "./terminalSnapshotPersistence";

import type { Terminal } from "@xterm/xterm";

class FakeSerializeAddon {
  /** Records the options the last serialize() was called with, so tests can
   *  assert alt-buffer exclusion. */
  public lastOptions: { scrollback?: number; excludeAltBuffer?: boolean } | undefined;
  constructor(private readonly responses: { [scrollback: number]: string }) {}
  // SerializeAddon's real signature: serialize({ scrollback, excludeAltBuffer }).
  serialize(opts?: { scrollback?: number; excludeAltBuffer?: boolean }) {
    this.lastOptions = opts;
    const sb = opts?.scrollback ?? 100_000;
    if (sb in this.responses) return this.responses[sb];
    // Find the largest configured scrollback ≤ requested.
    const keys = Object.keys(this.responses)
      .map(Number)
      .sort((a, b) => a - b);
    for (let i = keys.length - 1; i >= 0; i -= 1) {
      if (keys[i] <= sb) return this.responses[keys[i]];
    }
    return "";
  }
}

function makeTerm(bufferType: "normal" | "alternate" = "normal"): Terminal {
  return {
    buffer: { active: { type: bufferType } },
  } as unknown as Terminal;
}

function makeSource(
  addonResponses: { [scrollback: number]: string },
  bufferType: "normal" | "alternate" = "normal",
): SnapshotSource {
  return {
    term: makeTerm(bufferType),
    addon: new FakeSerializeAddon(addonResponses) as unknown as SnapshotSource["addon"],
  };
}

describe("terminalSnapshotPersistence", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  afterEach(() => {
    invokeMock.mockReset();
  });

  it("serializes the active buffer via SerializeAddon", () => {
    const source = makeSource({ 100_000: "\x1b[2Jhi" });
    const bytes = serializeTerminalSnapshot(source);
    expect(bytes).not.toBeNull();
    expect(new TextDecoder().decode(bytes!)).toBe("\x1b[2Jhi");
  });

  it("returns null for an empty buffer", () => {
    const source = makeSource({ 100_000: "" });
    expect(serializeTerminalSnapshot(source)).toBeNull();
  });

  it("persists raw bytes with the session id in a header", async () => {
    invokeMock.mockResolvedValueOnce(true);
    const source = makeSource({ 10_000: "hello" });
    await persistTerminalSnapshot("sess-1", source);
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith(
      "terminal_snapshot_persist",
      new TextEncoder().encode("hello"),
      { headers: { "x-raum-session-id": "sess-1" } },
    );
  });

  it("retries with smaller scrollback when backend rejects on size", async () => {
    // First two calls return false (over cap), third accepts.
    invokeMock
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(false)
      .mockResolvedValueOnce(true);
    // Each successive serialize produces shorter content so a real overflow
    // path would actually shrink — the test asserts the retry loop calls
    // `invoke` until acceptance, never byte-truncates the blob.
    const source = makeSource({
      10_000: "BIG".repeat(1000),
      5_000: "MED".repeat(500),
      2_500: "OK",
    });
    await persistTerminalSnapshot("sess-overflow", source);
    expect(invokeMock).toHaveBeenCalledTimes(3);
    const sentSizes = invokeMock.mock.calls.map((call) => (call[1] as Uint8Array).byteLength);
    // Each retry must send a smaller payload; we never byte-trim a single
    // blob — the loop re-serializes from xterm with a smaller scrollback.
    for (let i = 1; i < sentSizes.length; i += 1) {
      expect(sentSizes[i]).toBeLessThan(sentSizes[i - 1]);
    }
  });

  it("serializes the routine checkpoint at a bounded row budget", async () => {
    invokeMock.mockResolvedValueOnce(true);
    const addon = new FakeSerializeAddon({ 10_000: "checkpoint" });
    const source: SnapshotSource = {
      term: makeTerm("normal"),
      addon: addon as unknown as SnapshotSource["addon"],
    };
    await persistTerminalSnapshot("sess-budget", source);
    // SerializeAddon's scan is synchronous main-thread work, so the debounced
    // checkpoint never asks for the whole 100k-row buffer.
    expect(addon.lastOptions?.scrollback).toBe(10_000);
  });

  it("swallows persist errors so streaming is never blocked", async () => {
    invokeMock.mockRejectedValueOnce(new Error("disk full"));
    const source = makeSource({ 10_000: "hi" });
    await expect(persistTerminalSnapshot("sess-err", source)).resolves.toBeUndefined();
  });

  it("loads an ArrayBuffer response and returns a Uint8Array", async () => {
    const stored = new TextEncoder().encode("\x1b[Hhello");
    invokeMock.mockResolvedValueOnce(stored.buffer.slice(0, stored.byteLength));
    const result = await loadTerminalSnapshotBytes("sess-load");
    expect(invokeMock).toHaveBeenCalledWith("terminal_snapshot_load", {
      sessionId: "sess-load",
    });
    expect(result).toBeInstanceOf(Uint8Array);
    expect(new TextDecoder().decode(result!)).toBe("\x1b[Hhello");
  });

  it("loads a number[] fallback response (postMessage transport)", async () => {
    invokeMock.mockResolvedValueOnce(Array.from(new TextEncoder().encode("fallback")));
    const result = await loadTerminalSnapshotBytes("sess-json");
    expect(result).toBeInstanceOf(Uint8Array);
    expect(new TextDecoder().decode(result!)).toBe("fallback");
  });

  it("returns null when the backend has nothing", async () => {
    invokeMock.mockResolvedValueOnce(null);
    expect(await loadTerminalSnapshotBytes("missing")).toBeNull();
  });

  it("returns null for an empty-body response (raw transport's None)", async () => {
    invokeMock.mockResolvedValueOnce(new ArrayBuffer(0));
    expect(await loadTerminalSnapshotBytes("empty")).toBeNull();
  });

  it("returns null when the backend errors", async () => {
    invokeMock.mockRejectedValueOnce(new Error("io"));
    expect(await loadTerminalSnapshotBytes("err")).toBeNull();
  });

  it("moves a snapshot from the old session to the new one", async () => {
    const payload = new TextEncoder().encode("payload");
    const stored = payload.buffer.slice(0, payload.byteLength);
    invokeMock
      // load(old) returns bytes
      .mockResolvedValueOnce(stored)
      // persist(new) accepts
      .mockResolvedValueOnce(true)
      // delete(old) succeeds
      .mockResolvedValueOnce(undefined);
    await moveTerminalSnapshot("old-id", "new-id");
    const cmds = invokeMock.mock.calls.map((c) => c[0]);
    expect(cmds).toEqual([
      "terminal_snapshot_load",
      "terminal_snapshot_persist",
      "terminal_snapshot_delete",
    ]);
  });

  it("move is a no-op when the old snapshot does not exist", async () => {
    invokeMock.mockResolvedValueOnce(null);
    await moveTerminalSnapshot("old-empty", "new-id");
    expect(invokeMock).toHaveBeenCalledTimes(1);
  });

  it("move is a no-op when ids are equal", async () => {
    await moveTerminalSnapshot("same", "same");
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("excludes the alt buffer when the pane is on the alt screen", () => {
    const addon = new FakeSerializeAddon({ 100_000: "scrollback" });
    const source: SnapshotSource = {
      term: makeTerm("alternate"),
      addon: addon as unknown as SnapshotSource["addon"],
    };
    serializeTerminalSnapshot(source);
    expect(addon.lastOptions?.excludeAltBuffer).toBe(true);
  });

  it("keeps the alt buffer for a normal-mode pane", () => {
    const addon = new FakeSerializeAddon({ 100_000: "x" });
    const source: SnapshotSource = {
      term: makeTerm("normal"),
      addon: addon as unknown as SnapshotSource["addon"],
    };
    serializeTerminalSnapshot(source);
    expect(addon.lastOptions?.excludeAltBuffer).toBe(false);
  });

  describe("debounce + flush + cancel", () => {
    beforeEach(() => {
      vi.useFakeTimers();
    });
    afterEach(() => {
      vi.runOnlyPendingTimers();
      vi.useRealTimers();
    });

    it("flushes a pending debounced snapshot immediately on quit", async () => {
      invokeMock.mockResolvedValue(true);
      const source = makeSource({ 5_000: "tail" });
      scheduleTerminalSnapshotPersist("sess-flush", source);
      // Timer hasn't fired yet — nothing persisted.
      expect(invokeMock).not.toHaveBeenCalled();
      await flushAllTerminalSnapshotsNow();
      expect(invokeMock).toHaveBeenCalledWith(
        "terminal_snapshot_persist",
        new TextEncoder().encode("tail"),
        { headers: { "x-raum-session-id": "sess-flush" } },
      );
    });

    it("flushes at the same row budget as the checkpoint", async () => {
      // The save overwrites `snapshots/<session>.bin` wholesale, so a smaller
      // quit-time budget would replace a 10k-row snapshot with a shorter one —
      // a clean shutdown must never destroy scrollback a crash would keep.
      invokeMock.mockResolvedValue(true);
      const addon = new FakeSerializeAddon({ 10_000: "tail" });
      const source: SnapshotSource = {
        term: makeTerm("normal"),
        addon: addon as unknown as SnapshotSource["addon"],
      };
      scheduleTerminalSnapshotPersist("sess-quit-budget", source);
      await flushAllTerminalSnapshotsNow();
      expect(addon.lastOptions?.scrollback).toBe(10_000);
    });

    it("cancel clears the pending timer so it never persists after unmount", async () => {
      invokeMock.mockResolvedValue(true);
      const source = makeSource({ 5_000: "doomed" });
      scheduleTerminalSnapshotPersist("sess-cancel", source);
      cancelTerminalSnapshotPersist("sess-cancel");
      vi.advanceTimersByTime(5000);
      await Promise.resolve();
      expect(invokeMock).not.toHaveBeenCalled();
      // And the quit flush has nothing to flush for that session either.
      await flushAllTerminalSnapshotsNow();
      expect(invokeMock).not.toHaveBeenCalled();
    });

    it("cancelling a rotated-away id stops the quit flush from serializing it", async () => {
      // Models the pane session-id rotation A->B: both ids registered live
      // sources, but the pane cancels the OLD id on rotation (terminal-pane
      // setSessionId wrapper) so the quit flush only serializes the current id.
      invokeMock.mockResolvedValue(true);
      const oldSource = makeSource({ 5_000: "old" });
      const newSource = makeSource({ 5_000: "new" });
      scheduleTerminalSnapshotPersist("sess-A", oldSource);
      scheduleTerminalSnapshotPersist("sess-B", newSource);
      // Rotation prunes the old id's tracked source + timer.
      cancelTerminalSnapshotPersist("sess-A");
      await flushAllTerminalSnapshotsNow();
      const flushedIds = invokeMock.mock.calls
        .filter((c) => c[0] === "terminal_snapshot_persist")
        .map((c) => (c[2] as { headers: Record<string, string> }).headers["x-raum-session-id"]);
      expect(flushedIds).toContain("sess-B");
      expect(flushedIds).not.toContain("sess-A");
    });

    it("a max-staleness overflow checkpoints a long burst before re-arming", async () => {
      invokeMock.mockResolvedValue(true);
      const source = makeSource({ 10_000: "burst" });
      scheduleTerminalSnapshotPersist("sess-burst", source);
      // Advance past the max-staleness cap without the debounce firing, then
      // schedule again (simulating sustained output) — this must force a flush.
      vi.advanceTimersByTime(10_001);
      scheduleTerminalSnapshotPersist("sess-burst", source);
      await Promise.resolve();
      await Promise.resolve();
      expect(invokeMock).toHaveBeenCalledWith(
        "terminal_snapshot_persist",
        new TextEncoder().encode("burst"),
        { headers: { "x-raum-session-id": "sess-burst" } },
      );
      // Clean up the re-armed timer so afterEach doesn't double-fire.
      cancelTerminalSnapshotPersist("sess-burst");
    });
  });

  // Task 7.6: serialization is synchronous main-thread work and every pane arms
  // its own 2000 ms timer, so the aggregate duty cycle — and whether those
  // timers have drifted into alignment — is what the scheduling decision needs.
  describe("serialization counters", () => {
    beforeEach(() => {
      vi.useFakeTimers();
      vi.setSystemTime(1_000_000);
      countScopedMock.mockReset();
      __resetSnapshotSerializeStatsForTests();
    });

    afterEach(() => {
      vi.useRealTimers();
      __resetSnapshotSerializeStatsForTests();
    });

    /** Fake addon that burns `costMs` of (fake) wall clock per serialize. */
    function makeCostlySource(costMs: number, text = "body"): SnapshotSource {
      return {
        term: makeTerm(),
        addon: {
          serialize: () => {
            vi.setSystemTime(Date.now() + costMs);
            return text;
          },
        } as unknown as SnapshotSource["addon"],
      };
    }

    it("spaces checkpoints out by what the last serialize cost", async () => {
      invokeMock.mockResolvedValue(true);
      // 300 ms per serialize → the next checkpoint waits 20x that (6 s), not
      // the flat 2 s debounce, so a busy pane stays under 5 % of the thread.
      const source = makeCostlySource(300);
      await persistTerminalSnapshot("sess-cost", source);
      invokeMock.mockClear();

      scheduleTerminalSnapshotPersist("sess-cost", source);
      await vi.advanceTimersByTimeAsync(5_900);
      expect(invokeMock).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(200);
      expect(invokeMock).toHaveBeenCalledTimes(1);
      cancelTerminalSnapshotPersist("sess-cost");
    });

    it("never defers a checkpoint past the max-staleness cap", async () => {
      invokeMock.mockResolvedValue(true);
      const source = makeCostlySource(5_000);
      await persistTerminalSnapshot("sess-slow", source);
      invokeMock.mockClear();

      scheduleTerminalSnapshotPersist("sess-slow", source);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(invokeMock).toHaveBeenCalledTimes(1);
      cancelTerminalSnapshotPersist("sess-slow");
    });

    it("counts every synchronous serialization, retries included", async () => {
      invokeMock.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
      await persistTerminalSnapshot("sess-c", makeCostlySource(7));
      // One rejected serialize at 10k rows, one accepted at 5k.
      expect(countScopedMock.mock.calls).toEqual([
        ["snapshot-serialize", 7],
        ["snapshot-serialize", 7],
      ]);
      expect(snapshotSerializeStats().lastDurationMsBySession["sess-c"]).toBe(7);
    });

    it("records the last duration per session", async () => {
      invokeMock.mockResolvedValue(true);
      await persistTerminalSnapshot("sess-a", makeCostlySource(3));
      await persistTerminalSnapshot("sess-b", makeCostlySource(11));
      expect(snapshotSerializeStats().lastDurationMsBySession).toEqual({
        "sess-a": 3,
        "sess-b": 11,
      });
    });

    it("counts back-to-back serializations as one aligned burst and resets after a gap", () => {
      const source = makeSource({ 100_000: "hi" });
      serializeTerminalSnapshot(source);
      expect(snapshotSerializeStats().alignedBurstStreak).toBe(1);

      serializeTerminalSnapshot(source);
      expect(snapshotSerializeStats().alignedBurstStreak).toBe(2);

      vi.setSystemTime(Date.now() + 200);
      serializeTerminalSnapshot(source);
      const stats = snapshotSerializeStats();
      expect(stats.alignedBurstStreak).toBe(1);
      expect(stats.maxAlignedBurst).toBe(2);
    });
  });
});
