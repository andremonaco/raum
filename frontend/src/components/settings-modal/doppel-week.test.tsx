/**
 * What doppel cost and what came of it over the last 7 days: one line in a
 * project's settings under doppel, refetched when that project changes, and
 * nothing at all when it cannot be read.
 */
import { cleanup, render, screen, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
let changed: ((ev: { payload: { projectSlug?: string } }) => void) | undefined;
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_name: string, cb: typeof changed) => {
    changed = cb;
    return () => {};
  }),
}));

import { DoppelWeekPanel } from "./doppel-week";
import type { DoppelWeek } from "../../lib/doppel";
import { doppelWeekFixture as week } from "../../lib/doppel.testkit";

function serve(w: DoppelWeek | null) {
  invoke.mockImplementation(async (cmd: unknown) => {
    if (cmd === "doppel_week") {
      if (w === null) throw new Error("no service");
      return w;
    }
    return null;
  });
}
const weekCalls = () => invoke.mock.calls.filter((c) => c[0] === "doppel_week");

beforeEach(() => {
  changed = undefined;
});

afterEach(() => {
  cleanup();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
});

describe("<DoppelWeekPanel>", () => {
  it("shows the project's last 7 days in one line under its own heading", async () => {
    serve(week({ costMicros: 1_240_000, looks: 12, emptyLooks: 9, cards: 1, acted: 1 }));
    render(() => <DoppelWeekPanel slug="p" />);
    const line = await screen.findByTestId("doppel-week");
    expect(line.textContent).toBe(
      "Last 7 days: $1.24 · 12 looks, 9 found nothing · 1 card: 1 acted on",
    );
    expect(screen.getByRole("heading", { name: "Last 7 days" })).toBeTruthy();
    expect(weekCalls()).toEqual([["doppel_week", { projectSlug: "p" }]]);
    // Read-only: nothing to click.
    expect(screen.queryByRole("button")).toBeNull();
    expect(screen.queryByRole("switch")).toBeNull();
  });

  it("shows nothing when the week cannot be read", async () => {
    serve(null);
    render(() => <DoppelWeekPanel slug="p" />);
    await waitFor(() => expect(weekCalls()).toHaveLength(1));
    expect(screen.queryByTestId("doppel-week")).toBeNull();
    expect(screen.queryByRole("heading", { name: "Last 7 days" })).toBeNull();
  });

  it("is read again when its project changes, not another one", async () => {
    serve(week({ costMicros: 10_000, looks: 1 }));
    render(() => <DoppelWeekPanel slug="p" />);
    await screen.findByTestId("doppel-week");
    await waitFor(() => expect(changed).toBeDefined());
    changed!({ payload: { projectSlug: "q" } });
    expect(weekCalls()).toHaveLength(1);

    serve(week({ costMicros: 10_000, looks: 2 }));
    changed!({ payload: { projectSlug: "p" } });
    await waitFor(() =>
      expect(screen.getByTestId("doppel-week").textContent).toBe("Last 7 days: $0.01 · 2 looks"),
    );
  });
});
