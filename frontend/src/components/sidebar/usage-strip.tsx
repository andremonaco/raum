/**
 * Harness usage readout, pinned to the bottom of the expanded sidebar.
 *
 * Collapsed (default): one quiet mono line per harness in the unit that
 * fits how it is paid — percent of the tightest plan window for a
 * subscription that reports one (`7d 25%`, `~` when estimated), the
 * last-5-hours dollars (or tokens) for API keys and credits — and at most
 * one coloured mark: whichever of that plan window and the user's own
 * budgets is more pressing (warn tint at the threshold, destructive at
 * 100 %). Expanded: how the harness is billed, every plan window with where
 * its number comes from, reset time and projected run-out, then 5h / today /
 * 7d tokens, cost and budgets, and the top projects of the week.
 *
 * Budgets are soft: raum warns (here and with a one-off toast) and never
 * stops a running session. Dollar figures marked "≈" are estimates at API
 * list prices; OpenCode's are what OpenCode recorded.
 */

import { Component, For, Show, createMemo, createSignal, onMount } from "solid-js";

import {
  WINDOW_LABEL,
  billingLabel,
  costPrefix,
  describePlanSource,
  formatPercent,
  formatPlanPercent,
  formatResetsAt,
  formatTokens,
  formatUsd,
  liveSourceLabel,
  maxLevel,
  planLevel,
  primaryFigure,
  providerLevel,
  runsOutLabel,
  showsPlanUnit,
  tightestBudget,
  tightestPlanWindow,
  tightestProviderLimit,
  usageKindLabel,
  visibleHarnesses,
  windowsOf,
  type BudgetLevel,
  type HarnessUsage,
  type PlanWindow,
  type ProviderLimit,
} from "../../lib/usage";
import { initUsage, refreshUsage, usageLoading, usageReport } from "../../stores/usageStore";

const EXPANDED_KEY = "raum.usage.expanded";

function readExpanded(): boolean {
  try {
    return globalThis.localStorage?.getItem(EXPANDED_KEY) === "1";
  } catch {
    return false;
  }
}

function writeExpanded(v: boolean): void {
  try {
    globalThis.localStorage?.setItem(EXPANDED_KEY, v ? "1" : "0");
  } catch {
    /* storage unavailable */
  }
}

const LEVEL_CLASS: Record<BudgetLevel, string> = {
  ok: "text-foreground-subtle",
  warn: "text-warning",
  over: "text-destructive",
};

function limitText(l: ProviderLimit): string {
  if (l.usedPercent !== undefined) return `${l.label} ${formatPercent(l.usedPercent)}`;
  return l.reached ? `${l.label} limit hit` : l.label;
}

function limitTitle(l: ProviderLimit): string {
  const parts = [`provider limit (${l.kind})`];
  if (l.usedPercent !== undefined) parts.push(`${formatPercent(l.usedPercent)} used`);
  if (l.reached) parts.push("reached");
  if (l.resetsAtMs !== undefined) parts.push(`resets ${formatResetsAt(l.resetsAtMs)}`);
  parts.push(`as of ${formatResetsAt(l.observedAtMs)}`);
  return parts.join(" · ");
}

function planTitle(w: PlanWindow): string {
  const parts = [`${w.label} plan window: ${formatPlanPercent(w)} used`, describePlanSource(w)];
  if (w.resetsAtMs !== undefined) parts.push(`resets ${formatResetsAt(w.resetsAtMs)}`);
  const out = runsOutLabel(w);
  if (out) parts.push(`${out} at the current pace`);
  if (w.usdPerPercent !== undefined) {
    parts.push(`≈${formatUsd(w.usdPerPercent)} of API-priced usage per 1 % (learned)`);
  }
  parts.push(w.basis);
  return parts.join(" · ");
}

/** Plan-unit row headline: the tightest plan window, tinted only when it is
 *  the row's most pressing signal. */
const PlanHeadline: Component<{ harness: HarnessUsage; warnPercent: number }> = (props) => {
  const view = createMemo(() => {
    const w = tightestPlanWindow(props.harness);
    if (!w) return null;
    const level = planLevel(w, props.warnPercent);
    const budgetLevel = tightestBudget(props.harness)?.status.level ?? "ok";
    const tinted = level !== "ok" && maxLevel(level, budgetLevel) === level;
    return { w, level: tinted ? level : ("ok" as BudgetLevel) };
  });
  return (
    <Show when={view()}>
      {(v) => (
        <span
          class="flex min-w-0 flex-1 items-baseline gap-1.5 truncate tabular-nums"
          title={planTitle(v().w)}
        >
          <span
            class={v().level === "ok" ? "text-foreground" : LEVEL_CLASS[v().level]}
            data-testid="usage-plan"
            data-level={v().level}
          >
            {`${v().w.label} ${formatPlanPercent(v().w)}`}
          </span>
          <span class="truncate text-foreground-dim">
            {runsOutLabel(v().w) ??
              (v().w.resetsAtMs !== undefined ? `↺ ${formatResetsAt(v().w.resetsAtMs ?? 0)}` : "")}
          </span>
        </span>
      )}
    </Show>
  );
};

/** The single status mark of a collapsed row. On a plan-unit row only the
 *  user's budgets compete (the plan window is the headline). */
const RowMark: Component<{ harness: HarnessUsage; warnPercent: number }> = (props) => {
  // Whichever is more pressing — the user's budget wins ties.
  const mark = createMemo((): { text: string; level: BudgetLevel; title: string } | null => {
    const budget = tightestBudget(props.harness);
    if (showsPlanUnit(props.harness)) {
      if (!budget) return null;
      const w = tightestPlanWindow(props.harness);
      const planLvl = w ? planLevel(w, props.warnPercent) : "ok";
      const level = budget.status.level;
      return {
        text: `${formatPercent(budget.status.percent)} ${WINDOW_LABEL[budget.window]}`,
        // Tinted only when the budget, not the plan, is the pressing signal.
        level:
          level !== "ok" && maxLevel(level, planLvl) === level && level !== planLvl ? level : "ok",
        title: `your ${WINDOW_LABEL[budget.window]} budget`,
      };
    }
    const limit = tightestProviderLimit(props.harness);
    const budgetLevel = budget?.status.level ?? "ok";
    const limitLevel = limit ? providerLevel(limit, props.warnPercent) : "ok";
    if (budget && (!limit || maxLevel(budgetLevel, limitLevel) === budgetLevel)) {
      return {
        text: `${formatPercent(budget.status.percent)} ${WINDOW_LABEL[budget.window]}`,
        level: budgetLevel,
        title: `your ${WINDOW_LABEL[budget.window]} budget`,
      };
    }
    if (limit) return { text: limitText(limit), level: limitLevel, title: limitTitle(limit) };
    return null;
  });
  return (
    <Show when={mark()}>
      {(m) => (
        <span
          class={`shrink-0 tabular-nums ${LEVEL_CLASS[m().level]}`}
          data-testid="usage-mark"
          data-level={m().level}
          title={m().title}
        >
          {m().text}
        </span>
      )}
    </Show>
  );
};

const Details: Component<{ harness: HarnessUsage; warnPercent: number }> = (props) => {
  const windows = () => windowsOf(props.harness);
  const hasBudget = () => windows().some((w) => w.budget);
  const topProjects = () =>
    props.harness.projects.filter((p) => p.totals.totalTokens > 0).slice(0, 3);
  const isPlan = () => props.harness.billing.mode === "subscription";
  return (
    <div class="grid grid-cols-[3.25rem_repeat(3,minmax(0,1fr))] gap-x-1 gap-y-px pb-1 pl-1 text-foreground-dim">
      <span>billing</span>
      <span class="col-span-3 truncate text-right" title={props.harness.billing.source}>
        {billingLabel(props.harness.billing)}
      </span>
      <Show when={props.harness.liveSource}>
        {(s) => (
          <>
            <span>source</span>
            <span
              class="col-span-3 truncate text-right"
              title={liveSourceLabel(s())}
              data-testid={`usage-live-source-${props.harness.kind}`}
            >
              {liveSourceLabel(s())}
            </span>
          </>
        )}
      </Show>
      <For each={props.harness.planWindows}>
        {(w) => (
          <>
            <span>{w.label}</span>
            <span
              class={`col-span-3 truncate text-right tabular-nums ${LEVEL_CLASS[planLevel(w, props.warnPercent)]}`}
              title={planTitle(w)}
              data-testid={`usage-plan-window-${w.kind}`}
            >
              {[
                formatPlanPercent(w),
                describePlanSource(w),
                w.resetsAtMs !== undefined ? `↺ ${formatResetsAt(w.resetsAtMs)}` : null,
                runsOutLabel(w),
              ]
                .filter(Boolean)
                .join(" · ")}
            </span>
          </>
        )}
      </For>
      <span />
      <For each={windows()}>
        {(w) => <span class="text-right text-[9px] uppercase">{WINDOW_LABEL[w.window]}</span>}
      </For>
      <span title="input + output + cache writes (cache reads excluded)">tokens</span>
      <For each={windows()}>
        {(w) => (
          <span
            class="text-right tabular-nums text-foreground-subtle"
            title={`${formatTokens(w.totals.totalTokens)} including cache reads`}
          >
            {formatTokens(w.totals.freshTokens)}
          </span>
        )}
      </For>
      <span title={isPlan() ? "What this usage would cost at API list prices" : undefined}>
        {isPlan() ? "API $" : "cost"}
      </span>
      <For each={windows()}>
        {(w) => (
          <span
            class="text-right tabular-nums text-foreground-subtle"
            title={
              w.totals.unpricedTokens > 0
                ? `${formatTokens(w.totals.unpricedTokens)} tokens from models without a price`
                : undefined
            }
          >
            {w.totals.totalTokens === 0
              ? "—"
              : `${costPrefix(w.totals)}${formatUsd(w.totals.costUsd)}${w.totals.unpricedTokens > 0 ? "+" : ""}`}
          </span>
        )}
      </For>
      <Show when={hasBudget()}>
        <span>budget</span>
        <For each={windows()}>
          {(w) => (
            <span
              class={`text-right tabular-nums ${w.budget ? LEVEL_CLASS[w.budget.level] : ""}`}
              title={
                w.budget
                  ? [
                      w.budget.usdLimit !== undefined ? `${formatUsd(w.budget.usdLimit)}` : null,
                      w.budget.tokensLimit !== undefined
                        ? `${formatTokens(w.budget.tokensLimit)} tokens`
                        : null,
                    ]
                      .filter(Boolean)
                      .join(" / ")
                  : undefined
              }
            >
              {w.budget ? formatPercent(w.budget.percent) : "—"}
            </span>
          )}
        </For>
      </Show>
      <Show when={topProjects().length > 0}>
        <span>7d top</span>
        <span class="col-span-3 truncate text-right text-foreground-subtle">
          {topProjects()
            .map(
              (p) =>
                `${p.projectSlug ?? "other"} ${
                  p.totals.costUsd >= 0.005
                    ? formatUsd(p.totals.costUsd)
                    : formatTokens(p.totals.totalTokens)
                }`,
            )
            .join(" · ")}
        </span>
      </Show>
    </div>
  );
};

export const UsageStrip: Component = () => {
  const [expanded, setExpanded] = createSignal(readExpanded());
  onMount(() => void initUsage());

  const harnesses = createMemo(() => visibleHarnesses(usageReport()));
  const warnPercent = () => usageReport()?.warnPercent ?? 80;

  const toggle = () => {
    const next = !expanded();
    setExpanded(next);
    writeExpanded(next);
  };

  return (
    <Show when={harnesses().length > 0}>
      <section
        class="shrink-0 border-t border-border-subtle px-2 pt-1 pb-1.5 font-mono text-[10px]"
        aria-label="Harness usage"
        data-testid="usage-strip"
      >
        <div class="flex items-center gap-1 px-1 py-0.5">
          <button
            type="button"
            class="focus-ring flex min-w-0 flex-1 items-center gap-1 text-left text-[9px] uppercase tracking-wider text-foreground-dim hover:text-foreground-subtle"
            aria-expanded={expanded()}
            onClick={toggle}
            title={expanded() ? "Hide usage details" : "Show usage details"}
          >
            <span>usage</span>
          </button>
          <button
            type="button"
            class="focus-ring text-[9px] text-foreground-dim hover:text-foreground-subtle disabled:opacity-50"
            onClick={() => void refreshUsage()}
            disabled={usageLoading()}
            title="Re-read harness usage now"
            aria-label="Refresh usage"
          >
            {usageLoading() ? "…" : "↻"}
          </button>
        </div>
        <For each={harnesses()}>
          {(h) => (
            <div data-testid={`usage-row-${h.kind}`}>
              <button
                type="button"
                class="focus-ring flex w-full items-center gap-2 rounded px-1 py-0.5 text-left hover:bg-hover"
                onClick={toggle}
                title={`${usageKindLabel(h.kind)} (${billingLabel(h.billing)}) — 5h ${primaryFigure(h.fiveHour.totals)} · today ${primaryFigure(h.today.totals)} · 7d ${primaryFigure(h.week.totals)}`}
              >
                <span class="w-14 shrink-0 text-foreground-subtle">{usageKindLabel(h.kind)}</span>
                <Show
                  when={showsPlanUnit(h)}
                  fallback={
                    <span class="min-w-0 flex-1 truncate tabular-nums text-foreground">
                      {primaryFigure(h.fiveHour.totals)}
                      <span class="text-foreground-dim"> 5h</span>
                    </span>
                  }
                >
                  <PlanHeadline harness={h} warnPercent={warnPercent()} />
                </Show>
                <RowMark harness={h} warnPercent={warnPercent()} />
              </button>
              <Show when={expanded()}>
                <Details harness={h} warnPercent={warnPercent()} />
              </Show>
            </div>
          )}
        </For>
      </section>
    </Show>
  );
};
