import { describe, expect, it } from "vitest";

import { paneUsage } from "./paneUsage";
import { harness, report, totals } from "./usage.fixtures";
import type { ChatUsage } from "./usage";

const chat = (partial: Partial<ChatUsage>): ChatUsage => ({
  raumSessionId: "raum-1",
  harnessSessionId: "s1",
  kind: "claude-code",
  totals: totals({
    totalTokens: 160_000_000,
    freshTokens: 3_209_176,
    costUsd: 76.83,
    costEstimated: true,
    calls: 498,
  }),
  planShare: [],
  ...partial,
});

describe("native pane usage", () => {
  it("shows context fill and plan share for a subscription chat", () => {
    const usage = paneUsage(
      report([harness("claude-code", { billing: { mode: "subscription", source: "t" } })], {
        chats: [
          chat({
            context: {
              usedTokens: 57_936,
              windowTokens: 1_000_000,
              usedPercent: 5.79,
              estimated: false,
              observedAtMs: 0,
            },
            planShare: [["7d", 3.96]],
          }),
        ],
      }),
      "raum-1",
    );
    expect(usage?.context).toMatchObject({ percent: 5.79, warning: false });
    expect(usage?.context.tooltip).toContain("5% used");
    expect(usage?.consumption.percent).toBe(3.96);
    expect(usage?.consumption.tooltip).toContain("3% of the 7d plan window (estimated)");
  });

  it("shows dollars for an API chat, marks an estimated context, warns when nearly full", () => {
    const usage = paneUsage(
      report([harness("claude-code", { billing: { mode: "api", source: "t" } })], {
        chats: [
          chat({
            context: {
              usedTokens: 900_000,
              windowTokens: 1_000_000,
              usedPercent: 90,
              estimated: true,
              observedAtMs: 0,
            },
          }),
        ],
      }),
      "raum-1",
    );
    expect(usage?.context).toMatchObject({ percent: 90, warning: true });
    expect(usage?.context.tooltip).toContain("Estimated from the model");
    expect(usage?.consumption.percent).toBeUndefined();
    expect(usage?.consumption.tooltip).toContain("≈$76.83");
  });

  it("shows measured Codex context and estimated share of a credits limit", () => {
    const usage = paneUsage(
      report([harness("codex", { billing: { mode: "credits", source: "t" } })], {
        chats: [
          chat({
            kind: "codex",
            context: {
              usedTokens: 19_000,
              windowTokens: 475_000,
              usedPercent: 4,
              estimated: false,
              observedAtMs: 0,
            },
            planShare: [["spend", 0.5]],
          }),
        ],
      }),
      "raum-1",
    );
    expect(usage?.context.percent).toBe(4);
    expect(usage?.context.tooltip).toContain("4% used");
    expect(usage?.consumption.percent).toBe(0.5);
    expect(usage?.consumption.tooltip).toContain("<1% of the spend limit (estimated)");
  });

  it("shows OpenCode totals and marks missing context data", () => {
    const usage = paneUsage(
      report([harness("opencode")], {
        chats: [
          chat({
            kind: "opencode",
            totals: totals({ totalTokens: 10_000, freshTokens: 8_000, costUsd: 0.15 }),
          }),
        ],
      }),
      "raum-1",
    );
    expect(usage?.context.percent).toBeUndefined();
    expect(usage?.context.tooltip).toBe("Context window size unavailable");
    expect(usage?.consumption.percent).toBeUndefined();
    expect(usage?.consumption.tooltip).toContain("8.0k tokens");
    expect(usage?.consumption.tooltip).toContain("$0.15");
  });

  it("renders nothing for a pane without usage", () => {
    expect(paneUsage(report([harness("codex")]), "raum-9")).toBeUndefined();
  });
});
