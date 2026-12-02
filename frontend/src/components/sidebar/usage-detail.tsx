import { type Component, type JSX, For, Index, Show, createSignal } from "solid-js";

import {
  WINDOW_LABEL,
  billingLabel,
  costPrefix,
  describeBudget,
  describePlanSource,
  formatPercent,
  formatPlanPercent,
  formatResetsAt,
  formatTokens,
  formatUsd,
  liveSourceLabel,
  planLevel,
  providerLevel,
  runsOutLabel,
  windowsOf,
  type BudgetLevel,
  type HarnessUsage,
  type PlanWindow,
  type UsageTotals,
  type UsageWindowId,
} from "../../lib/usage";
import { ChevronRightIcon } from "../icons";

const METER_TONE: Record<BudgetLevel, { value: string; fill: string }> = {
  ok: { value: "text-foreground", fill: "bg-foreground-subtle" },
  warn: { value: "text-warning", fill: "bg-warning" },
  over: { value: "text-destructive", fill: "bg-destructive" },
};

const SEGMENT_CLASS =
  "focus-ring h-6 flex-1 rounded px-1.5 text-[10px] text-foreground-subtle hover:bg-hover aria-pressed:bg-selected aria-pressed:text-foreground";

export function planTitle(window: PlanWindow): string {
  const parts = [describePlanSource(window), window.basis];
  if (window.resetsAtMs !== undefined) parts.push(`resets ${formatResetsAt(window.resetsAtMs)}`);
  const out = runsOutLabel(window);
  if (out) parts.push(`${out} at the current pace`);
  if (window.usdPerPercent !== undefined) {
    parts.push(`≈${formatUsd(window.usdPerPercent)} of API-priced usage per 1 % (learned)`);
  }
  return parts.join(" · ");
}

const LimitMeter: Component<{
  label: string;
  value: string;
  percent?: number;
  level: BudgetLevel;
  note?: string;
  title?: string;
}> = (props) => (
  <div class="flex flex-col gap-1" title={props.title}>
    <div class="flex items-start justify-between gap-2">
      <span class="min-w-0 break-words text-foreground-subtle">{props.label}</span>
      <span class={`shrink-0 font-medium ${METER_TONE[props.level].value}`}>{props.value}</span>
    </div>
    <Show when={props.percent !== undefined}>
      <div class="h-1 overflow-hidden rounded-full bg-selected" aria-hidden="true">
        <div
          class={`h-full rounded-full ${METER_TONE[props.level].fill}`}
          style={{ width: `${Math.min(100, Math.max(0, props.percent ?? 0))}%` }}
        />
      </div>
    </Show>
    <Show when={props.note}>
      <p class="text-[10px] text-foreground-subtle">{props.note}</p>
    </Show>
  </div>
);

function cost(totals: UsageTotals): string {
  if (totals.totalTokens === 0) return "—";
  if (totals.unpricedTokens >= totals.totalTokens) return "Unpriced";
  return `${costPrefix(totals)}${formatUsd(totals.costUsd)}${totals.unpricedTokens > 0 ? "+" : ""}`;
}

export const UsageDetail: Component<{
  harness: HarnessUsage;
  warnPercent: number;
  initialWindow: UsageWindowId;
}> = (props) => {
  const windows = () => windowsOf(props.harness);
  const budgets = () => windows().filter((w) => w.budget);
  const hasLimits = () =>
    props.harness.planWindows.length > 0 ||
    props.harness.providerLimits.length > 0 ||
    props.harness.billing.creditsBalance !== undefined ||
    budgets().length > 0;
  const [view, setView] = createSignal<"limits" | "activity">("limits");
  const [period, setPeriod] = createSignal(props.initialWindow);
  const current = () => windows().find((w) => w.window === period()) ?? props.harness.fiveHour;
  const projects = () => props.harness.projects.filter((p) => p.totals.totalTokens > 0).slice(0, 3);

  const dataSource = () => (
    <details class="group text-[10px] text-foreground-subtle">
      <summary class="focus-ring flex w-fit cursor-pointer list-none items-center gap-1 rounded hover:text-foreground [&::-webkit-details-marker]:hidden">
        <ChevronRightIcon class="size-3 motion-safe:transition-transform group-open:rotate-90" />
        Data source
      </summary>
      <div class="mt-1 space-y-1 pl-4 break-words">
        <p title={props.harness.billing.source}>{billingLabel(props.harness.billing)}</p>
        <Show when={props.harness.liveSource}>
          {(source) => <p>{liveSourceLabel(source())}</p>}
        </Show>
        <For each={props.harness.planWindows}>
          {(w) => (
            <p title={w.basis}>
              {w.label} · {describePlanSource(w)}
            </p>
          )}
        </For>
      </div>
    </details>
  );

  return (
    <div class="flex flex-col gap-3">
      <Show when={hasLimits()}>
        <div role="group" aria-label="Usage detail" class="flex gap-0.5 rounded-md bg-canvas p-0.5">
          <button
            type="button"
            class={SEGMENT_CLASS}
            aria-pressed={view() === "limits"}
            onClick={() => setView("limits")}
          >
            Limits
          </button>
          <button
            type="button"
            class={SEGMENT_CLASS}
            aria-pressed={view() === "activity"}
            onClick={() => setView("activity")}
          >
            Activity
          </button>
        </div>
      </Show>
      <Show
        when={hasLimits() && view() === "limits"}
        fallback={
          <>
            <div
              role="group"
              aria-label="Activity period"
              class="flex gap-0.5 rounded-md bg-canvas p-0.5"
            >
              <Index each={windows()}>
                {(w) => (
                  <button
                    type="button"
                    class={SEGMENT_CLASS}
                    aria-pressed={period() === w().window}
                    onClick={() => setPeriod(w().window)}
                  >
                    {WINDOW_LABEL[w().window]}
                  </button>
                )}
              </Index>
            </div>
            <dl class="grid grid-cols-2 gap-2">
              <ActivityStat
                label="Tokens"
                title={`${formatTokens(current().totals.totalTokens)} including cache reads`}
              >
                {formatTokens(current().totals.freshTokens)}
              </ActivityStat>
              <ActivityStat
                label={props.harness.billing.mode === "subscription" ? "API cost" : "Cost"}
                title={
                  current().totals.unpricedTokens > 0
                    ? `${formatTokens(current().totals.unpricedTokens)} tokens from models without a price`
                    : props.harness.billing.mode === "subscription"
                      ? "At API list prices"
                      : undefined
                }
              >
                {cost(current().totals)}
              </ActivityStat>
            </dl>
            <Show when={period() === "week" && projects().length > 0}>
              <div>
                <h3 class="mb-1 text-[10px] text-foreground-subtle">Top projects</h3>
                <ul class="space-y-0.5">
                  <For each={projects()}>
                    {(p) => (
                      <li class="flex justify-between gap-2">
                        <span class="min-w-0 truncate" title={p.projectSlug ?? "Other"}>
                          {p.projectSlug ?? "Other"}
                        </span>
                        <span class="shrink-0 text-foreground-subtle">
                          {primaryProjectFigure(p.totals)}
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </div>
            </Show>
          </>
        }
      >
        <Show when={props.harness.billing.creditsBalance?.toFixed(2)}>
          {(balance) => (
            <div class="flex items-center justify-between gap-2">
              <span class="text-foreground-subtle">Credits left</span>
              <span class="font-medium text-foreground">{balance()}</span>
            </div>
          )}
        </Show>
        <Show
          when={props.harness.planWindows.length > 0}
          fallback={
            <For each={props.harness.providerLimits}>
              {(limit) => (
                <LimitMeter
                  label={limit.label}
                  value={
                    limit.usedPercent === undefined
                      ? limit.reached
                        ? "Reached"
                        : "—"
                      : formatPercent(limit.usedPercent)
                  }
                  percent={limit.usedPercent ?? (limit.reached ? 100 : undefined)}
                  level={providerLevel(limit, props.warnPercent)}
                  note={
                    limit.resetsAtMs === undefined
                      ? undefined
                      : `Resets ${formatResetsAt(limit.resetsAtMs)}`
                  }
                  title={`Observed ${formatResetsAt(limit.observedAtMs)}`}
                />
              )}
            </For>
          }
        >
          <For each={props.harness.planWindows}>
            {(w) => (
              <div data-testid={`usage-plan-window-${w.kind}`}>
                <LimitMeter
                  label={w.label}
                  value={formatPlanPercent(w)}
                  percent={w.usedPercent}
                  level={planLevel(w, props.warnPercent)}
                  note={[
                    w.resetsAtMs === undefined ? null : `Resets ${formatResetsAt(w.resetsAtMs)}`,
                    runsOutLabel(w),
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                  title={planTitle(w)}
                />
              </div>
            )}
          </For>
        </Show>
        <For each={budgets()}>
          {(w) => (
            <Show when={w.budget}>
              {(budget) => (
                <LimitMeter
                  label={`${WINDOW_LABEL[w.window]} budget`}
                  value={formatPercent(budget().percent)}
                  percent={budget().percent}
                  level={budget().level}
                  note={describeBudget(budget(), w.totals)}
                />
              )}
            </Show>
          )}
        </For>
      </Show>
      {dataSource()}
    </div>
  );
};

const ActivityStat: Component<{ label: string; title?: string; children: JSX.Element }> = (
  props,
) => (
  <div class="min-w-0">
    <dt class="text-[10px] text-foreground-subtle">{props.label}</dt>
    <dd class="break-words text-sm font-medium text-foreground" title={props.title}>
      {props.children}
    </dd>
  </div>
);

function primaryProjectFigure(totals: UsageTotals): string {
  return totals.costUsd >= 0.005 ? cost(totals) : formatTokens(totals.totalTokens) + " tok";
}
