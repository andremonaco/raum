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

function usageTitle(chat: ChatUsage, mode: BillingMode | undefined): string {
  const t = chat.totals;
  const lines = [
    `Session usage${chat.model ? ` · ${chat.model}` : ""}`,
    `${formatTokens(t.freshTokens)} tokens (${formatTokens(t.totalTokens)} incl. cache reads), ${t.calls} calls`,
  ];
  if (t.costUsd > 0 || t.unpricedTokens < t.totalTokens) {
    lines.push(
      `${costPrefix(t)}${formatUsd(t.costUsd)}${t.costEstimated ? " at API list prices" : ""}`,
    );
  }
  if (mode === "subscription" || mode === "credits") {
    for (const [label, pct] of chat.planShare) {
      const percent = pct < 1 ? "<1%" : formatPercent(pct);
      const window = label === "spend" ? "spend limit" : `${label} plan window`;
      lines.push(`${percent} of the ${window} (estimated)`);
    }
  }
  return lines.join("\n");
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
        ? `Context window: ${formatPercent(context.usedPercent)} used (${formatTokens(context.usedTokens)} of ${formatTokens(context.windowTokens)} tokens)${
            context.estimated ? "\nEstimated from the model's context window" : ""
          }`
        : "Context window size unavailable",
      warning: (context?.usedPercent ?? 0) >= CONTEXT_WARN_PERCENT,
    },
    consumption: {
      percent: share?.[1],
      tooltip: hasConsumption ? usageTitle(chat, mode) : "Session usage unavailable",
    },
  };
}
