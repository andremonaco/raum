/**
 * What came of the work the developer handed doppel, under the week's cost:
 * a rate only with a denominator, nothing claimed from silence, how long
 * raum was closed, and in a project the jobs each count rests on.
 */
import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn(async (..._args: unknown[]): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...a: unknown[]) => invoke(...a),
  Channel: class {},
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));

import { DoppelWeekPanel, DoppelWeekTotal } from "./doppel-week";
import type { DoppelWeek, DoppelWeekResults } from "../../lib/doppel";
import { doppelWeekFixture as week } from "../../lib/doppel.testkit";

const HOUR = 3_600_000;

const results = (over: Partial<DoppelWeekResults> = {}): DoppelWeekResults => ({
  eligible: 0,
  unasked: 0,
  verified: 0,
  steppedIn: 0,
  unnecessary: 0,
  corrected: 0,
  reverted: 0,
  links: [],
  ...over,
});

function serve(w: DoppelWeek) {
  invoke.mockImplementation(async (cmd: unknown) => (cmd === "doppel_week" ? w : null));
}

afterEach(() => {
  cleanup();
  invoke.mockReset();
  invoke.mockImplementation(async () => null);
});

describe("the week's results", () => {
  it("say what came of the work handed over, with the jobs behind each count", async () => {
    serve(
      week({
        costMicros: 10_000,
        looks: 1,
        unobservedMs: 14 * HOUR,
        results: results({
          eligible: 3,
          unasked: 2,
          verified: 3,
          steppedIn: 1,
          unnecessary: 1,
          corrected: 1,
          reverted: 1,
          links: [
            { projectSlug: "p", kind: "unasked", title: "CI fails on main" },
            { projectSlug: "p", kind: "corrected" },
          ],
        }),
      }),
    );
    render(() => <DoppelWeekPanel slug="p" />);
    const line = await screen.findByTestId("doppel-week-results");
    expect(line.textContent).toBe(
      "Work you handed over: 2 of 3 done before you asked · you stepped in on 1 · " +
        "3 results verified · 1 corrected by you · 1 merge reverted · " +
        "1 question you marked unnecessary · raum was closed for 14 h",
    );
    const jobs = screen.getByTestId("doppel-week-jobs").querySelectorAll("li");
    expect(Array.from(jobs, (li) => li.textContent)).toEqual([
      "CI fails on main: done before you asked",
      "an earlier job: you corrected it",
    ]);
    // Read-only, and no time saved is claimed.
    expect(screen.queryByRole("button")).toBeNull();
    expect(line.textContent).not.toMatch(/saved/);
  });

  it("give no rate without anything handed over, and claim nothing from silence", async () => {
    serve(week({ looks: 2, costMicros: 10_000, results: results({ verified: 2 }) }));
    render(() => <DoppelWeekPanel slug="p" />);
    const line = await screen.findByTestId("doppel-week-results");
    expect(line.textContent).toBe(
      "Work you handed over: none yet, so no rate · 2 results verified",
    );
    expect(screen.queryByTestId("doppel-week-jobs")).toBeNull();
  });

  it("show a short time with raum closed in minutes", async () => {
    serve(week({ unobservedMs: HOUR / 2, results: results() }));
    render(() => <DoppelWeekPanel slug="p" />);
    expect((await screen.findByTestId("doppel-week-results")).textContent).toBe(
      "Work you handed over: none yet, so no rate · raum was closed for 30 min",
    );
  });

  it("show nothing extra from a backend that does not count them", async () => {
    serve(week({ costMicros: 10_000, looks: 1 }));
    render(() => <DoppelWeekPanel slug="p" />);
    await screen.findByTestId("doppel-week");
    expect(screen.queryByTestId("doppel-week-results")).toBeNull();
  });

  it("show under every project's cost, without the jobs", async () => {
    serve(
      week({
        costMicros: 3_100_000,
        cards: 9,
        acted: 5,
        results: results({
          eligible: 4,
          unasked: 3,
          links: [{ projectSlug: "p", kind: "unasked", title: "CI fails on main" }],
        }),
      }),
    );
    render(() => <DoppelWeekTotal />);
    expect((await screen.findByTestId("doppel-week-results")).textContent).toBe(
      "Work you handed over: 3 of 4 done before you asked",
    );
    expect(screen.getByTestId("doppel-week-total")).toBeTruthy();
    expect(screen.queryByTestId("doppel-week-jobs")).toBeNull();
  });
});

it("only records an explicit correction against its project and attempt", async () => {
  serve(
    week({
      results: results({
        links: [{ kind: "unasked", projectSlug: "p", title: "Test CI", attemptId: 7 }],
      }),
    }),
  );
  render(() => <DoppelWeekPanel slug="p" />);
  const button = await screen.findByRole("button", { name: "Result was wrong" });
  expect(invoke.mock.calls.some(([cmd]) => cmd === "doppel_week_feedback")).toBe(false);
  await fireEvent.click(button);
  await screen.findByRole("button", { name: "Recorded" });
  expect(invoke).toHaveBeenCalledWith("doppel_week_feedback", {
    projectSlug: "p",
    attemptId: 7,
    feedback: "incorrect",
  });
});
