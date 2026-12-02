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
    expect(usage?.text).toBe("ctx 5% · ~3% 7d");
    expect(usage?.warning).toBe(false);
    expect(usage?.tooltip).toContain("3.2M tokens");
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
    expect(usage?.text).toBe("ctx ~90% · ≈$76.83");
    expect(usage?.warning).toBe(true);
  });

  it("renders nothing for a pane without usage", () => {
    expect(paneUsage(report([harness("codex")]), "raum-9")).toBeUndefined();
  });
});
