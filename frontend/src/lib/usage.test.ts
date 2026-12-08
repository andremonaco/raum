import { describe, expect, it } from "vitest";

import {
  billingLabel,
  budgetCrossings,
  describeBudget,
  describePlanSource,
  formatPlanPercent,
  liveSourceLabel,
  formatPercent,
  formatResetsAt,
  formatTokens,
  formatUsd,
  harnessLevel,
  normalizeUsageConfig,
  planLevel,
  primaryFigure,
  providerLevel,
  showsPlanUnit,
  tightestBudget,
  tightestPlanWindow,
  utcOffsetTransitions,
  visibleHarnesses,
  type ProviderLimit,
} from "./usage";
import { budget, harness, planWindow, report, totals } from "./usage.fixtures";

describe("formatTokens", () => {
  it("compacts by magnitude", () => {
    expect(formatTokens(0)).toBe("0");
    expect(formatTokens(999)).toBe("999");
    expect(formatTokens(1_234)).toBe("1.2k");
    expect(formatTokens(12_345)).toBe("12k");
    expect(formatTokens(999_499)).toBe("999k");
    expect(formatTokens(999_500)).toBe("1.0M");
    expect(formatTokens(290_582_588)).toBe("291M");
    expect(formatTokens(1_011_559_807)).toBe("1.0B");
  });
});

describe("formatUsd", () => {
  it("keeps cents only where they matter", () => {
    expect(formatUsd(0)).toBe("$0");
    expect(formatUsd(0.004)).toBe("<$0.01");
    expect(formatUsd(0.02221)).toBe("$0.02");
    expect(formatUsd(4.1)).toBe("$4.10");
    expect(formatUsd(182.4)).toBe("$182");
    expect(formatUsd(1_234)).toBe("$1.2k");
    expect(formatUsd(25_000)).toBe("$25k");
  });

  it("formats percentages without rounding up into a level", () => {
    expect(formatPercent(79.9)).toBe("79%");
    expect(formatPercent(100)).toBe("100%");
    expect(formatPercent(5_000)).toBe("999%+");
  });
});

describe("primaryFigure", () => {
  it("prefers dollars, marks estimates, falls back to tokens", () => {
    expect(primaryFigure(totals())).toBe("—");
    expect(primaryFigure(totals({ totalTokens: 10, costUsd: 4.1, costEstimated: true }))).toBe(
      "≈$4.10",
    );
    expect(primaryFigure(totals({ totalTokens: 10, costUsd: 4.1 }))).toBe("$4.10");
    // Subscription provider that records $0, or an unpriced model.
    expect(primaryFigure(totals({ totalTokens: 31_485 }))).toBe("31k tok");
  });
});

describe("formatResetsAt", () => {
  const now = new Date(2026, 11, 1, 12, 0).getTime();
  it("shows a clock time today, a weekday this week, a date beyond", () => {
    expect(formatResetsAt(new Date(2026, 11, 1, 14, 30).getTime(), now)).toBe("14:30");
    expect(formatResetsAt(new Date(2026, 11, 3, 8, 5).getTime(), now)).toBe("Thu 08:05");
    expect(formatResetsAt(new Date(2026, 11, 24, 8, 5).getTime(), now)).toBe("12/24");
  });
  it("dates a past reading the same way", () => {
    expect(formatResetsAt(new Date(2026, 11, 1, 9, 15).getTime(), now)).toBe("09:15");
    expect(formatResetsAt(new Date(2026, 10, 28, 9, 15).getTime(), now)).toBe("Sat 09:15");
    expect(formatResetsAt(new Date(2026, 10, 2, 9, 15).getTime(), now)).toBe("11/02");
  });
});

describe("utcOffsetTransitions", () => {
  // Europe/Berlin in 2026: summer time from 29 Mar 01:00 UTC to 25 Oct 01:00 UTC.
  const spring = Date.UTC(2026, 2, 29, 1, 0);
  const autumn = Date.UTC(2026, 9, 25, 1, 0);
  const berlin = (ms: number) => (ms >= spring && ms < autumn ? 120 : 60);

  it("pins each daylight-saving change to its minute", () => {
    const from = Date.UTC(2026, 9, 17, 12, 34, 56);
    expect(utcOffsetTransitions(from, Date.UTC(2027, 0, 31), berlin)).toEqual([
      [from, 120],
      [autumn, 60],
    ]);
    const march = Date.UTC(2026, 2, 20, 7, 0);
    expect(utcOffsetTransitions(march, autumn + 3_600_000, berlin)).toEqual([
      [march, 60],
      [spring, 120],
      [autumn, 60],
    ]);
  });

  it("is one entry for a zone without changes", () => {
    const from = Date.UTC(2026, 0, 1);
    expect(utcOffsetTransitions(from, from + 400 * 86_400_000, () => -480)).toEqual([[from, -480]]);
  });
});

describe("levels", () => {
  const limit = (usedPercent: number | undefined, reached = false): ProviderLimit => ({
    label: "5h",
    kind: "primary",
    usedPercent,
    reached,
    observedAtMs: 0,
  });

  it("judges provider limits with the warn threshold", () => {
    expect(providerLevel(limit(10), 80)).toBe("ok");
    expect(providerLevel(limit(85), 80)).toBe("warn");
    expect(providerLevel(limit(85), 90)).toBe("ok");
    expect(providerLevel(limit(100), 80)).toBe("over");
    expect(providerLevel(limit(undefined, true), 80)).toBe("over");
  });

  it("takes the worst of budgets and provider limits", () => {
    const h = harness("codex", {
      fiveHourBudget: budget(50),
      weekBudget: budget(85),
      limits: [limit(20)],
    });
    expect(tightestBudget(h)?.window).toBe("week");
    expect(harnessLevel(h, 80)).toBe("warn");
    const hit = harness("claude-code", { limits: [limit(undefined, true)] });
    expect(harnessLevel(hit, 80)).toBe("over");
    expect(harnessLevel(harness("opencode"), 80)).toBe("ok");
  });
});

describe("visibleHarnesses", () => {
  it("shows installed harnesses and any with usage this week", () => {
    const r = report([
      harness("claude-code"),
      harness("codex", { installed: false }),
      harness("opencode", { installed: false, week: totals({ totalTokens: 5 }) }),
    ]);
    expect(visibleHarnesses(r).map((h) => h.kind)).toEqual(["claude-code", "opencode"]);
    expect(visibleHarnesses({ ...r, enabled: false })).toEqual([]);
    expect(visibleHarnesses(null)).toEqual([]);
  });
});

describe("budgetCrossings", () => {
  it("announces only upward moves", () => {
    const prev = report([harness("claude-code", { fiveHourBudget: budget(50) })]);
    const warn = report([harness("claude-code", { fiveHourBudget: budget(85) })]);
    const over = report([harness("claude-code", { fiveHourBudget: budget(120) })]);

    expect(budgetCrossings(prev, prev)).toEqual([]);
    const toWarn = budgetCrossings(prev, warn);
    expect(toWarn).toHaveLength(1);
    expect(toWarn[0]).toMatchObject({ kind: "claude-code", window: "five-hour", level: "warn" });
    expect(budgetCrossings(warn, warn)).toEqual([]);
    expect(budgetCrossings(warn, over)[0]?.level).toBe("over");
    expect(budgetCrossings(over, over)).toEqual([]);
    // Back down is silent.
    expect(budgetCrossings(over, prev)).toEqual([]);
  });

  it("on first load, only an exceeded budget is announced", () => {
    const warn = report([harness("claude-code", { fiveHourBudget: budget(85) })]);
    const over = report([harness("codex", { weekBudget: budget(130) })]);
    expect(budgetCrossings(null, warn)).toEqual([]);
    expect(budgetCrossings(null, over).map((c) => c.window)).toEqual(["week"]);
  });

  it("treats a newly set budget as coming from ok", () => {
    const none = report([harness("codex")]);
    const set = report([harness("codex", { todayBudget: budget(90) })]);
    expect(budgetCrossings(none, set)[0]?.level).toBe("warn");
  });
});

describe("describeBudget", () => {
  it("names the limit that decides", () => {
    const t = totals({
      totalTokens: 8_000_000,
      freshTokens: 1_200_000,
      costUsd: 21.3,
      costEstimated: true,
    });
    expect(
      describeBudget(
        budget(106, { usdLimit: 20, usdPercent: 106, tokensLimit: 5e6, tokensPercent: 24 }),
        t,
      ),
    ).toBe("≈$21.30 of $20.00");
    expect(describeBudget(budget(120, { tokensLimit: 1e6, tokensPercent: 120 }), t)).toBe(
      "1.2M of 1.0M tokens",
    );
  });
});

describe("plan windows", () => {
  it("marks estimates and describes their basis", () => {
    const now = new Date(2026, 11, 1, 12, 0).getTime();
    const at = new Date(2026, 11, 1, 11, 5).getTime();
    expect(formatPlanPercent(planWindow("7d", 25))).toBe("25%");
    expect(formatPlanPercent(planWindow("7d", 26.8, { source: "extrapolated" }))).toBe("~26%");
    expect(formatPlanPercent(planWindow("7d Fable", 100))).toBe("100%");
    expect(describePlanSource(planWindow("7d", 25, { observedAtMs: at }), now)).toBe(
      "measured 11:05",
    );
    expect(
      describePlanSource(planWindow("7d", 26, { source: "extrapolated", observedAtMs: at }), now),
    ).toBe("reading 11:05 + usage since");
    expect(
      describePlanSource(planWindow("5h", 12, { source: "estimated", calibrationSamples: 3 }), now),
    ).toBe("estimate · 3 readings");
    expect(planLevel(planWindow("7d", 85), 80)).toBe("warn");
    expect(planLevel(planWindow("7d", 100), 80)).toBe("over");
  });

  it("uses plan units whenever a plan or spend window is reported, except for API keys", () => {
    const sub = harness("claude-code", {
      billing: { mode: "subscription", source: "t" },
      planWindows: [planWindow("7d", 25), planWindow("5h", 60)],
    });
    expect(showsPlanUnit(sub)).toBe(true);
    expect(tightestPlanWindow(sub)?.label).toBe("5h");
    expect(
      showsPlanUnit(harness("claude-code", { billing: { mode: "subscription", source: "t" } })),
    ).toBe(false);
    // A credits workspace's exact spend limit is a plan unit too.
    expect(
      showsPlanUnit(
        harness("codex", {
          billing: { mode: "credits", source: "t" },
          planWindows: [planWindow("spend", 1.5, { kind: "spend_limit" })],
        }),
      ),
    ).toBe(true);
    expect(
      showsPlanUnit(
        harness("claude-code", {
          billing: { mode: "api", source: "t" },
          planWindows: [planWindow("7d", 10)],
        }),
      ),
    ).toBe(false);
    expect(billingLabel({ mode: "credits", plan: "business", source: "t" })).toBe(
      "credits · business",
    );
    expect(
      billingLabel({ mode: "credits", plan: "ent26", source: "t", creditsBalance: 492.534 }),
    ).toBe("credits · ent26 · 492.53 left");
    expect(
      liveSourceLabel(
        {
          name: "claude probe",
          enabled: true,
          lastOkMs: new Date(2026, 11, 1, 13, 5).getTime(),
          runs7d: 2,
          tokens7d: 1382,
          costUsd7d: 0.0003,
        },
        new Date(2026, 11, 1, 13, 30).getTime(),
      ),
    ).toBe("claude probe · 13:05 · 2 runs, 1.4k tok, <$0.01 (7d)");
    expect(
      liveSourceLabel({
        name: "codex app-server",
        enabled: true,
        lastError: "rpc error -32603: Internal error",
        runs7d: 0,
        tokens7d: 0,
        costUsd7d: 0,
      }),
    ).toBe("codex app-server · failed: rpc error -32603: Internal error");
    expect(
      describePlanSource(
        planWindow("7d", 29, {
          observedAtMs: new Date(2026, 11, 1, 13, 5).getTime(),
          origin: "claude probe",
        }),
        new Date(2026, 11, 1, 13, 6).getTime(),
      ),
    ).toBe("measured 13:05 · claude probe");
    expect(billingLabel({ mode: "api", source: "t" })).toBe("API key");
  });
});

describe("normalizeUsageConfig", () => {
  it("fills what serde omitted", () => {
    expect(normalizeUsageConfig(undefined)).toEqual({
      enabled: true,
      warn_percent: 80,
      claude_probe: true,
      claude_probe_minutes: 10,
      codex_rate_limits: true,
      codex_rate_limits_minutes: 3,
      claude_statusline: false,
      "claude-code": {},
      codex: {},
      opencode: {},
      prices: {},
    });
    const cfg = normalizeUsageConfig({ warn_percent: 70, codex: { daily_usd: 5 } });
    expect(cfg.warn_percent).toBe(70);
    expect(cfg.codex.daily_usd).toBe(5);
    expect(cfg.enabled).toBe(true);
  });
});
