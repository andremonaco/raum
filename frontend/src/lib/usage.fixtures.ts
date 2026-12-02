/** Test fixtures for the usage readout (shared by several suites). */

import type {
  BudgetStatus,
  HarnessUsage,
  PlanWindow,
  ProviderLimit,
  UsageKind,
  UsageReport,
  UsageTotals,
  WindowUsage,
} from "./usage";

export function totals(partial: Partial<UsageTotals> = {}): UsageTotals {
  return {
    inputTokens: 0,
    outputTokens: 0,
    cacheReadTokens: 0,
    cacheWriteTokens: 0,
    totalTokens: 0,
    freshTokens: 0,
    costUsd: 0,
    costEstimated: false,
    unpricedTokens: 0,
    calls: 0,
    ...partial,
  };
}

export function budget(percent: number, partial: Partial<BudgetStatus> = {}): BudgetStatus {
  return {
    percent,
    level: percent >= 100 ? "over" : percent >= 80 ? "warn" : "ok",
    ...partial,
  };
}

function win(window: WindowUsage["window"], t: UsageTotals, b?: BudgetStatus): WindowUsage {
  return { window, startMs: 0, totals: t, ...(b ? { budget: b } : {}) };
}

export function harness(
  kind: UsageKind,
  opts: {
    installed?: boolean;
    fiveHour?: UsageTotals;
    today?: UsageTotals;
    week?: UsageTotals;
    fiveHourBudget?: BudgetStatus;
    todayBudget?: BudgetStatus;
    weekBudget?: BudgetStatus;
    limits?: ProviderLimit[];
    projects?: HarnessUsage["projects"];
    billing?: HarnessUsage["billing"];
    planWindows?: PlanWindow[];
  } = {},
): HarnessUsage {
  const five = opts.fiveHour ?? totals();
  return {
    kind,
    installed: opts.installed ?? true,
    fiveHour: win("five-hour", five, opts.fiveHourBudget),
    today: win("today", opts.today ?? five, opts.todayBudget),
    week: win("week", opts.week ?? opts.today ?? five, opts.weekBudget),
    daily: [],
    projects: opts.projects ?? [],
    models: [],
    providerLimits: opts.limits ?? [],
    billing: opts.billing ?? { mode: "unknown", source: "test" },
    planWindows: opts.planWindows ?? [],
  };
}

export function report(harnesses: HarnessUsage[], partial: Partial<UsageReport> = {}): UsageReport {
  return {
    generatedAtMs: 0,
    enabled: true,
    warnPercent: 80,
    utcOffsetMinutes: 0,
    harnesses,
    chats: [],
    ...partial,
  };
}

export function planWindow(
  label: string,
  usedPercent: number,
  partial: Partial<PlanWindow> = {},
): PlanWindow {
  return {
    kind: label === "5h" ? "five_hour" : "seven_day",
    label,
    usedPercent,
    source: "measured",
    basis: "reported by the harness",
    calibrationSamples: 0,
    ...partial,
  };
}
