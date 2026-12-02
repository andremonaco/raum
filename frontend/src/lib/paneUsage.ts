/**
 * Per-chat usage in the native pane header: context fill and what this
 * session used — share of the plan window for a subscription, dollars (or
 * tokens) otherwise. One quiet mono line; the only tint is a warning when
 * the context window is nearly full. Everything else is in the tooltip.
 *
 * Fed by the usage report (`usage-changed`), which the backend refreshes
 * after every harness turn, so it follows the conversation without polling.
 */

import {
  chatFor,
  chatSummary,
  costPrefix,
  formatPercent,
  formatTokens,
  formatUsd,
  type ChatUsage,
  type UsageReport,
} from "./usage";

/** Context fill at which the chip turns to a warning. */
const CONTEXT_WARN_PERCENT = 85;

function chatTitle(chat: ChatUsage): string {
  const t = chat.totals;
  const lines = [
    `this chat${chat.model ? ` · ${chat.model}` : ""}`,
    `${formatTokens(t.freshTokens)} tokens (${formatTokens(t.totalTokens)} incl. cache reads), ${t.calls} calls`,
    `${costPrefix(t)}${formatUsd(t.costUsd)}${t.costEstimated ? " at API list prices" : ""}`,
  ];
  if (chat.context) {
    lines.push(
      `context ${formatPercent(chat.context.usedPercent)} of ${formatTokens(chat.context.windowTokens)}${
        chat.context.estimated ? " (window size inferred from the model)" : ""
      }`,
    );
  }
  for (const [label, pct] of chat.planShare) {
    lines.push(`≈${pct < 1 ? "<1" : Math.floor(pct)} % of the ${label} plan window (estimated)`);
  }
  return lines.join("\n");
}

export interface PaneUsage {
  text: string;
  tooltip: string;
  warning: boolean;
}

export function paneUsage(report: UsageReport | null, sessionId: string): PaneUsage | undefined {
  const chat = chatFor(report, sessionId);
  if (!chat) return;
  const mode = report?.harnesses.find((h) => h.kind === chat.kind)?.billing.mode;
  const text = chatSummary(chat, mode);
  if (!text) return;
  return {
    text,
    tooltip: chatTitle(chat),
    warning: (chat.context?.usedPercent ?? 0) >= CONTEXT_WARN_PERCENT,
  };
}
