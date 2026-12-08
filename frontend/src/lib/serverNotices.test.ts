/**
 * The two "restart the terminal server" notices name what a restart costs:
 * the running sessions. A count tmux did not give in time is unknown, never
 * "0 running sessions".
 */
import { afterEach, describe, expect, it, vi } from "vitest";

const h = vi.hoisted(() => ({ status: null as unknown }));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => h.status),
}));
vi.mock("solid-sonner", () => ({ toast: vi.fn() }));

import { toast } from "solid-sonner";

/** The description of the toast a fresh notice module shows for `status`. */
async function description(
  module: "./serverRestartNotice" | "./tmuxVersionNotice",
  status: Record<string, unknown>,
): Promise<string> {
  vi.resetModules();
  h.status = status;
  const notice = await import(module);
  const show =
    "maybeShowServerRestartNotice" in notice
      ? notice.maybeShowServerRestartNotice
      : notice.maybeShowTmuxVersionNotice;
  await show();
  const call = vi.mocked(toast).mock.calls.at(-1);
  return (call?.[1] as { description?: string } | undefined)?.description ?? "";
}

describe("server restart notices", () => {
  afterEach(() => {
    vi.mocked(toast).mockClear();
  });

  it.each([
    ["./serverRestartNotice" as const, { needed: true }],
    ["./tmuxVersionNotice" as const, { needed: true, server_version: "3.5a", binary_fixed: true }],
  ])(
    "%s names the sessions a restart stops, or says it could not count them",
    async (module, base) => {
      expect(await description(module, { ...base, live_sessions: 3 })).toContain(
        "3 running sessions",
      );
      expect(await description(module, { ...base, live_sessions: 1 })).toContain(
        "1 running session",
      );
      const unknown = await description(module, { ...base, live_sessions: null });
      expect(unknown).toContain("couldn't count them");
      expect(unknown).not.toMatch(/\b0 running sessions|null/);
    },
  );
});
