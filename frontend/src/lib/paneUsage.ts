/**
 * Per-chat usage in the native pane header: context fill and what this
 * session used — share of the plan window for a subscription, dollars (or
 * tokens) otherwise. The native grid draws a context ring and a usage meter.
 *
 * Fed by the usage report (`usage-changed`), which the backend refreshes
 * after every harness turn, so it follows the conversation without polling.
 */

import {
  chatFor,
  costPrefix,
  formatPercent,
  formatTokens,
  formatUsd,
  type ChatUsage,
  type BillingMode,
  type UsageReport,
} from "./usage";

/** Context fill at which the chip turns to a warning. */
const CONTEXT_WARN_PERCENT = 85;

/** One line: what the session used, and what that is of the plan (on a
 *  subscription) or what it cost. */
function usageTitle(chat: ChatUsage, mode: BillingMode | undefined): string {
  const t = chat.totals;
  const parts = [`${formatTokens(t.freshTokens)} tokens`];
  const share = mode === "subscription" || mode === "credits" ? chat.planShare[0] : undefined;
  if (share) {
    const [label, pct] = share;
    const percent = pct < 1 ? "<1%" : formatPercent(pct);
    parts.push(`${percent} of ${label === "spend" ? "the spend limit" : `the ${label} plan`}`);
  } else if (t.costUsd > 0) {
    parts.push(`${costPrefix(t)}${formatUsd(t.costUsd)}`);
  }
  return parts.join(" · ");
}

interface PaneUsageIndicator {
  percent?: number;
  tooltip: string;
}

export interface PaneUsage {
  context: PaneUsageIndicator & { warning: boolean };
  consumption: PaneUsageIndicator;
}

export function paneUsage(report: UsageReport | null, sessionId: string): PaneUsage | undefined {
  const chat = chatFor(report, sessionId);
  if (!chat) return;
  const context = chat.context;
  const hasConsumption = chat.totals.totalTokens > 0;
  if (!context && !hasConsumption) return;
  const mode = report?.harnesses.find((h) => h.kind === chat.kind)?.billing.mode;
  const share = mode === "subscription" || mode === "credits" ? chat.planShare[0] : undefined;
  return {
    context: {
      percent: context?.usedPercent,
      tooltip: context
        ? `${formatTokens(context.usedTokens)} of ${formatTokens(context.windowTokens)} tokens`
        : "Context size unavailable",
      warning: (context?.usedPercent ?? 0) >= CONTEXT_WARN_PERCENT,
    },
    consumption: {
      percent: share?.[1],
      tooltip: hasConsumption ? usageTitle(chat, mode) : "Usage unavailable",
    },
  };
}
