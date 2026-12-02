/**
 * Run an async task on demand without ever overlapping it. Requests landing
 * within `debounceMs` of each other collapse into one run, at most one run is
 * in flight, and every request that arrives while it runs collapses into ONE
 * trailing re-run — so a burst of change signals costs one or two runs, never
 * a refetch storm, and the last signal is never lost.
 */
export interface CoalescedTask {
  /** Ask for a run. Cheap: call it on every signal. */
  request(): void;
  /** Drop any pending or trailing run. An in-flight run finishes unobserved. */
  dispose(): void;
}

export function createCoalescedTask(
  task: () => Promise<unknown>,
  debounceMs: number,
): CoalescedTask {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let running = false;
  /** A request arrived while a run was in flight. */
  let again = false;
  let disposed = false;

  const arm = (): void => {
    if (timer === undefined) timer = setTimeout(run, debounceMs);
  };

  function run(): void {
    timer = undefined;
    if (disposed) return;
    running = true;
    void Promise.resolve()
      .then(task)
      .catch(() => {
        /* The task owns its error reporting; a failure must not wedge the queue. */
      })
      .finally(() => {
        running = false;
        if (!again || disposed) return;
        again = false;
        arm();
      });
  }

  return {
    request() {
      if (disposed) return;
      if (running) {
        again = true;
        return;
      }
      arm();
    },
    dispose() {
      disposed = true;
      again = false;
      clearTimeout(timer);
      timer = undefined;
    },
  };
}
