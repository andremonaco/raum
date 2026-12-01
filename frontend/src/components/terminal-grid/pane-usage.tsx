/**
 * Per-chat usage in a harness pane's header: context fill and what this
 * session used — share of the plan window for a subscription, dollars (or
 * tokens) otherwise. One quiet mono line; the only tint is a warning when
 * the context window is nearly full. Everything else is in the tooltip.
 *
 * Fed by the usage report (`usage-changed`), which the backend refreshes
 * after every harness turn, so it follows the conversation without polling.
 */

import { Component, Show, createMemo, onMount } from "solid-js";

import {
  chatFor,
  chatSummary,
  costPrefix,
  formatPercent,
  formatTokens,
  formatUsd,
  type ChatUsage,
} from "../../lib/usage";
import { initUsage, usageReport } from "../../stores/usageStore";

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

export const PaneUsage: Component<{ sessionId?: string }> = (props) => {
  // Idempotent; the sidebar readout may be collapsed and never ask.
  onMount(() => void initUsage());
  const chat = createMemo(() => chatFor(usageReport(), props.sessionId));
  const mode = createMemo(() => {
    const c = chat();
    return c ? usageReport()?.harnesses.find((h) => h.kind === c.kind)?.billing.mode : undefined;
  });
  const text = createMemo(() => {
    const c = chat();
    return c ? chatSummary(c, mode()) : "";
  });
  const warn = () => (chat()?.context?.usedPercent ?? 0) >= CONTEXT_WARN_PERCENT;
  return (
    <Show when={text()}>
      <span
        class="mr-1 max-w-[16rem] shrink truncate font-mono text-[10px] tabular-nums"
        classList={{ "text-warning": warn(), "text-foreground-dim": !warn() }}
        title={chatTitle(chat() as ChatUsage)}
        data-testid="pane-usage"
      >
        {text()}
      </span>
    </Show>
  );
};
