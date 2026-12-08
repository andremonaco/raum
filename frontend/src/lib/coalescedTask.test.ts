/**
 * The History tab's live head-check rides on this: one status push per file
 * write while an agent works must cost one `git log`, not one per push.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { createCoalescedTask } from "./coalescedTask";

/** A task whose runs stay in flight until the test settles them. */
function deferredTask() {
  const settlers: Array<() => void> = [];
  const task = vi.fn(
    () =>
      new Promise<void>((resolve) => {
        settlers.push(resolve);
      }),
  );
  const settle = async () => {
    settlers.shift()?.();
    await vi.advanceTimersByTimeAsync(0);
  };
  return { task, settle };
}

describe("createCoalescedTask", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("collapses a burst of requests into one run after the debounce", async () => {
    const { task } = deferredTask();
    const coalesced = createCoalescedTask(task, 200);

    coalesced.request();
    coalesced.request();
    coalesced.request();
    await vi.advanceTimersByTimeAsync(199);
    expect(task).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(1);
    expect(task).toHaveBeenCalledTimes(1);
  });

  it("never overlaps runs and folds mid-flight requests into one trailing run", async () => {
    const { task, settle } = deferredTask();
    const coalesced = createCoalescedTask(task, 200);

    coalesced.request();
    await vi.advanceTimersByTimeAsync(200);
    expect(task).toHaveBeenCalledTimes(1);

    // Still in flight: these must neither start a second run nor be lost.
    coalesced.request();
    coalesced.request();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(task).toHaveBeenCalledTimes(1);

    await settle();
    await vi.advanceTimersByTimeAsync(200);
    expect(task).toHaveBeenCalledTimes(2);

    // Nothing arrived during the trailing run: the queue drains.
    await settle();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(task).toHaveBeenCalledTimes(2);
  });

  it("keeps serving requests after a run fails", async () => {
    const task = vi.fn(async () => {
      throw new Error("git log failed");
    });
    const coalesced = createCoalescedTask(task, 50);

    coalesced.request();
    await vi.advanceTimersByTimeAsync(50);
    coalesced.request();
    await vi.advanceTimersByTimeAsync(50);
    expect(task).toHaveBeenCalledTimes(2);
  });

  it("drops pending and trailing runs once disposed", async () => {
    const { task, settle } = deferredTask();
    const coalesced = createCoalescedTask(task, 200);

    coalesced.request();
    await vi.advanceTimersByTimeAsync(200);
    coalesced.request();
    coalesced.dispose();
    await settle();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(task).toHaveBeenCalledTimes(1);

    coalesced.request();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(task).toHaveBeenCalledTimes(1);
  });
});
