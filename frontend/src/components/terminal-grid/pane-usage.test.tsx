import { cleanup, render, screen } from "@solidjs/testing-library";
import { afterEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => null) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));
vi.mock("solid-sonner", () => ({ toast: Object.assign(vi.fn(), { warning: vi.fn() }) }));

import { PaneUsage } from "./pane-usage";
import { __resetUsageStoreForTests, applyUsageReport } from "../../stores/usageStore";
import { harness, report, totals } from "../../lib/usage.fixtures";
import type { ChatUsage } from "../../lib/usage";

afterEach(() => {
  cleanup();
  __resetUsageStoreForTests();
});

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

describe("<PaneUsage>", () => {
  it("shows context fill and plan share for a subscription chat", () => {
    applyUsageReport(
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
    );
    render(() => <PaneUsage sessionId="raum-1" />);
    const chip = screen.getByTestId("pane-usage");
    expect(chip).toHaveTextContent("ctx 5% · ~3% 7d");
    expect(chip).toHaveClass("text-foreground-dim");
    expect(chip.getAttribute("title")).toContain("3.2M tokens");
  });

  it("shows dollars for an API chat, marks an estimated context, warns when nearly full", () => {
    applyUsageReport(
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
    );
    render(() => <PaneUsage sessionId="raum-1" />);
    const chip = screen.getByTestId("pane-usage");
    expect(chip).toHaveTextContent("ctx ~90% · ≈$76.83");
    expect(chip).toHaveClass("text-warning");
  });

  it("renders nothing for a pane without usage", () => {
    applyUsageReport(report([harness("codex")]));
    render(() => <PaneUsage sessionId="raum-9" />);
    expect(screen.queryByTestId("pane-usage")).toBeNull();
  });
});
