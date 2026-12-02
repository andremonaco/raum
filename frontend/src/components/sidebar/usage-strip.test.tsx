/**
 * The sidebar usage readout: one quiet row per harness, a single coloured
 * mark at the warn / over thresholds, details on demand, and a one-off toast
 * when a budget is crossed (soft limit — nothing is stopped).
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeMock = vi.fn();
const toastWarning = vi.fn();
const toastPlain = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => invokeMock(cmd, args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("solid-sonner", () => ({
  toast: Object.assign((...a: unknown[]) => toastPlain(...a), {
    warning: (...a: unknown[]) => toastWarning(...a),
  }),
}));

import { UsageStrip } from "./usage-strip";
import { __resetUsageStoreForTests, applyUsageReport } from "../../stores/usageStore";
import { budget, harness, planWindow, report, totals } from "../../lib/usage.fixtures";

const OK = report([
  harness("claude-code", {
    fiveHour: totals({ totalTokens: 290_000_000, costUsd: 182.4, costEstimated: true }),
    week: totals({
      totalTokens: 1_011_559_807,
      freshTokens: 32_232_710,
      costUsd: 639.3,
      costEstimated: true,
    }),
    projects: [{ projectSlug: "raum", totals: totals({ totalTokens: 5, costUsd: 135 }) }],
  }),
  harness("codex", {
    fiveHour: totals({ totalTokens: 67_922_036 }),
    limits: [
      {
        label: "5h",
        kind: "primary",
        usedPercent: 42.5,
        resetsAtMs: Date.now() + 3_600_000,
        windowMinutes: 300,
        reached: false,
        observedAtMs: Date.now(),
      },
    ],
  }),
  harness("opencode", { installed: false }),
]);

beforeEach(() => {
  try {
    localStorage.clear();
  } catch {
    /* no storage */
  }
});

afterEach(() => {
  cleanup();
  __resetUsageStoreForTests();
  invokeMock.mockReset();
  toastWarning.mockReset();
  toastPlain.mockReset();
});

describe("<UsageStrip>", () => {
  it("renders one row per visible harness with its 5h figure", async () => {
    invokeMock.mockResolvedValue(OK);
    render(() => <UsageStrip />);
    await waitFor(() => expect(screen.getByTestId("usage-strip")).toBeInTheDocument());
    expect(invokeMock).toHaveBeenCalledWith(
      "usage_report",
      expect.objectContaining({ utcOffsetMinutes: expect.any(Number) }),
    );
    expect(screen.getByTestId("usage-row-claude-code")).toHaveTextContent("≈$182");
    // No price → tokens; the provider's own limit is the row's mark.
    const codex = screen.getByTestId("usage-row-codex");
    expect(codex).toHaveTextContent("68M tok");
    expect(codex).toHaveTextContent("5h 42%");
    // Not installed and unused this week → no row.
    expect(screen.queryByTestId("usage-row-opencode")).toBeNull();
    expect(screen.queryByText("tokens")).toBeNull();
    expect(screen.queryByRole("heading", { name: "Usage" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Customize usage" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Refresh usage" })).toBeNull();
  });

  it("stays hidden without a backend or when tracking is off", async () => {
    invokeMock.mockRejectedValue(new Error("no tauri"));
    render(() => <UsageStrip />);
    await Promise.resolve();
    expect(screen.queryByTestId("usage-strip")).toBeNull();
    applyUsageReport({ ...OK, enabled: false });
    expect(screen.queryByTestId("usage-strip")).toBeNull();
  });

  it("marks warn and over budgets with one tinted figure and warns once", async () => {
    invokeMock.mockResolvedValue(OK);
    render(() => <UsageStrip />);
    await waitFor(() => expect(screen.getByTestId("usage-strip")).toBeInTheDocument());

    const withBudget = (pct: number) =>
      report([
        harness("claude-code", {
          fiveHour: totals({ totalTokens: 10, costUsd: 17, costEstimated: true }),
          fiveHourBudget: budget(pct, { usdLimit: 20, usdPercent: pct }),
        }),
      ]);

    applyUsageReport(withBudget(85));
    let mark = screen.getByTestId("usage-mark");
    expect(mark).toHaveAttribute("data-level", "warn");
    expect(mark).toHaveClass("text-warning");
    expect(mark).toHaveTextContent("85% 5h");
    expect(toastPlain).toHaveBeenCalledTimes(1);

    applyUsageReport(withBudget(110));
    mark = screen.getByTestId("usage-mark");
    expect(mark).toHaveAttribute("data-level", "over");
    expect(mark).toHaveClass("text-destructive");
    expect(toastWarning).toHaveBeenCalledTimes(1);
    expect(String(toastWarning.mock.calls[0]?.[0])).toContain("over its budget");
    // The toast is explicit that nothing is stopped.
    expect(JSON.stringify(toastWarning.mock.calls[0]?.[1])).toContain("does not stop");

    // Staying over does not re-announce.
    applyUsageReport(withBudget(130));
    expect(toastWarning).toHaveBeenCalledTimes(1);
  });

  it("shows one harness at a time and switches activity periods", async () => {
    invokeMock.mockResolvedValue(OK);
    render(() => <UsageStrip />);
    await waitFor(() => expect(screen.getByTestId("usage-strip")).toBeInTheDocument());
    fireEvent.click(screen.getByRole("button", { name: /^Claude\b/, expanded: false }));
    const claude = within(screen.getByRole("region", { name: "Claude usage details" }));
    fireEvent.click(claude.getByRole("button", { name: "7d" }));
    // Token rows count fresh tokens (cache reads excluded).
    expect(claude.getByText("32M")).toBeInTheDocument();
    expect(claude.getByText("raum")).toBeInTheDocument();
    expect(claude.getByText("$135")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Codex\b/, expanded: false }));
    expect(screen.queryByRole("region", { name: "Claude usage details" })).toBeNull();
    const codex = within(screen.getByRole("region", { name: "Codex usage details" }));
    expect(codex.getByText("42%")).toBeInTheDocument();
    fireEvent.click(codex.getByText("Data source"));
    expect(codex.getByText("cost as recorded")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Codex\b/, expanded: true }));
    expect(screen.queryByRole("region", { name: "Codex usage details" })).toBeNull();
  });

  it("shows a subscription in plan percent, marking estimates and run-out", async () => {
    const now = Date.now();
    invokeMock.mockResolvedValue(
      report([
        harness("claude-code", {
          fiveHour: totals({ totalTokens: 10, costUsd: 30, costEstimated: true }),
          billing: { mode: "subscription", plan: "Max 20x", source: "test" },
          planWindows: [
            planWindow("7d", 26.8, {
              source: "extrapolated",
              observedAtMs: now - 3_600_000,
              resetsAtMs: now + 2 * 86_400_000,
              runsOutAtMs: now + 20 * 3_600_000,
              usdPerPercent: 19.4,
              calibrationSamples: 1,
            }),
            planWindow("7d Fable", 100, { kind: "seven_day_overage_included" }),
          ],
        }),
      ]),
    );
    render(() => <UsageStrip />);
    await waitFor(() => expect(screen.getByTestId("usage-strip")).toBeInTheDocument());
    // The tightest window is the headline: the Fable limit was hit.
    const plan = screen.getByTestId("usage-plan");
    expect(plan).toHaveTextContent("7d Fable 100%");
    expect(plan).toHaveAttribute("data-level", "over");
    expect(plan).toHaveClass("text-destructive");

    fireEvent.click(screen.getByRole("button", { name: /^Claude\b/, expanded: false }));
    const details = within(screen.getByRole("region", { name: "Claude usage details" }));
    // An extrapolated value carries "~" and says what it rests on.
    const weekly = details.getByTestId("usage-plan-window-seven_day");
    expect(weekly).toHaveTextContent("~26%");
    expect(weekly).toHaveTextContent(/out ~/);
    fireEvent.click(details.getByText("Data source"));
    expect(details.getByText("plan · Max 20x")).toBeInTheDocument();
    expect(details.getByText(/reading \d\d:\d\d \+ usage since/)).toBeInTheDocument();
    fireEvent.click(details.getByRole("button", { name: "Activity" }));
    expect(details.getByText("API cost")).toBeInTheDocument();
  });
});
