/** Compact harness usage and a single inspector at the bottom of the sidebar. */

import {
  type Component,
  type ParentComponent,
  For,
  Show,
  createMemo,
  createSignal,
  onMount,
} from "solid-js";
import { Dynamic } from "solid-js/web";

import { kindDisplayLabel } from "../../lib/agentKind";
import {
  WINDOW_LABEL,
  formatPercent,
  formatPlanPercent,
  formatResetsAt,
  maxLevel,
  planLevel,
  primaryFigure,
  providerLevel,
  runsOutLabel,
  showsPlanUnit,
  tightestBudget,
  tightestPlanWindow,
  tightestProviderLimit,
  visibleHarnesses,
  windowsOf,
  type BudgetLevel,
  type HarnessUsage,
  type ProviderLimit,
  type UsageKind,
} from "../../lib/usage";
import { initUsage, usageReport, usageSidebarPreferences } from "../../stores/usageStore";
import { ClockIcon, HARNESS_ICONS } from "../icons";
import { UsageDetail, planTitle } from "./usage-detail";

const PANEL_CLASS =
  "mt-1 max-h-[min(15rem,42vh)] overflow-y-auto overscroll-contain rounded-lg bg-surface-raised p-2.5 text-[11px]";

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

/** Plan-unit row headline: the tightest plan window, tinted only when it is
 *  the row's most pressing signal. */
const PlanHeadline: Component<{
  harness: HarnessUsage;
  warnPercent: number;
  showResetTimes: boolean;
}> = (props) => {
  const view = createMemo(() => {
    const w = tightestPlanWindow(props.harness);
    if (!w) return null;
    const level = planLevel(w, props.warnPercent);
    const budgetLevel = tightestBudget(props.harness)?.status.level ?? "ok";
    const tinted = level !== "ok" && maxLevel(level, budgetLevel) === level;
    const runOut = runsOutLabel(w);
    const reset = w.resetsAtMs === undefined ? undefined : formatResetsAt(w.resetsAtMs);
    return { w, level: tinted ? level : ("ok" as BudgetLevel), runOut, reset };
  });
  return (
    <Show when={view()}>
      {(v) => (
        <span class="flex min-w-0 flex-1 items-center gap-2" title={planTitle(v().w)}>
          <span
            class={`flex max-w-full shrink-0 items-center gap-1.5 font-medium ${v().level === "ok" ? "text-foreground" : LEVEL_CLASS[v().level]}`}
            data-testid="usage-plan"
            data-level={v().level}
          >
            <span class="truncate font-normal text-foreground-subtle">{v().w.label}</span>{" "}
            <span class="shrink-0">{formatPlanPercent(v().w)}</span>
          </span>
          <Show when={v().runOut ?? (props.showResetTimes ? v().reset : undefined)}>
            {(timing) => (
              <span class="ml-auto min-w-0 truncate text-[10px] text-foreground-dim">
                <Show when={!v().runOut}>
                  <ClockIcon class="mr-1 inline-block size-3 align-text-bottom" />
                  <span class="sr-only">Resets at </span>
                </Show>
                {timing()}
              </span>
            )}
          </Show>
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
          class={`max-w-[50%] shrink-0 truncate text-[10px] ${LEVEL_CLASS[m().level]}`}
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

export function sidebarUsageRows(harnesses: HarnessUsage[]): HarnessUsage[] {
  const hidden = usageSidebarPreferences().hidden;
  return harnesses.filter((harness) => !hidden.includes(harness.kind));
}

/** The same collapsed rows appear in the sidebar and the settings preview. */
export const UsageSummary: ParentComponent<{
  harnesses: HarnessUsage[];
  warnPercent: number;
  selected?: UsageKind;
  onSelect?: (kind: UsageKind) => void;
}> = (props) => {
  const preferences = usageSidebarPreferences;
  return (
    <Show when={props.harnesses.length > 0}>
      <section
        class="mx-1 mb-1 shrink-0 pt-2 font-mono tabular-nums"
        aria-label="Harness usage"
        data-testid="usage-strip"
      >
        <For each={props.harnesses.map((harness) => harness.kind)}>
          {(kind) => {
            const Icon = HARNESS_ICONS[kind];
            const label = kindDisplayLabel(kind);
            const harness = () => props.harnesses.find((item) => item.kind === kind);
            return (
              <Show when={harness()}>
                {(h) => (
                  <Dynamic
                    component={props.onSelect ? "button" : "div"}
                    type={props.onSelect ? "button" : undefined}
                    class="group flex h-[26px] w-full min-w-0 items-center gap-2 rounded-lg px-2 text-left text-[11px]"
                    classList={{
                      "focus-ring transition-colors hover:bg-hover aria-expanded:bg-selected":
                        !!props.onSelect,
                    }}
                    aria-expanded={props.onSelect ? props.selected === kind : undefined}
                    onClick={props.onSelect ? () => props.onSelect?.(kind) : undefined}
                    data-testid={`usage-row-${kind}`}
                    title={label}
                  >
                    <Icon
                      mono
                      class={`size-3.5 shrink-0 text-foreground-subtle ${props.onSelect ? "group-hover:text-foreground" : ""}`}
                    />
                    <span class="sr-only">{label}</span>{" "}
                    <Show
                      when={showsPlanUnit(h())}
                      fallback={
                        <span class="min-w-0 flex-1 truncate font-medium text-foreground">
                          {primaryFigure(
                            windowsOf(h()).find((w) => w.window === preferences().period)?.totals ??
                              h().fiveHour.totals,
                          )}{" "}
                          <span class="text-[10px] font-normal text-foreground-subtle">
                            {WINDOW_LABEL[preferences().period]}
                          </span>
                        </span>
                      }
                    >
                      <PlanHeadline
                        harness={h()}
                        warnPercent={props.warnPercent}
                        showResetTimes={preferences().showResetTimes}
                      />
                    </Show>{" "}
                    <RowMark harness={h()} warnPercent={props.warnPercent} />
                  </Dynamic>
                )}
              </Show>
            );
          }}
        </For>
        {props.children}
      </section>
    </Show>
  );
};

export const UsageStrip: Component = () => {
  const [selected, setSelected] = createSignal<UsageKind | null>(null);
  const visible = createMemo(() => sidebarUsageRows(visibleHarnesses(usageReport())));
  const active = createMemo(() => visible().find((h) => h.kind === selected()));
  const warnPercent = () => usageReport()?.warnPercent ?? 80;
  onMount(() => void initUsage());

  return (
    <UsageSummary
      harnesses={visible()}
      warnPercent={warnPercent()}
      selected={active()?.kind}
      onSelect={(kind) => setSelected((current) => (current === kind ? null : kind))}
    >
      <Show when={active()}>
        {(h) => (
          <section class={PANEL_CLASS} aria-label={`${kindDisplayLabel(h().kind)} usage details`}>
            <UsageDetail
              harness={h()}
              warnPercent={warnPercent()}
              initialWindow={usageSidebarPreferences().period}
            />
          </section>
        )}
      </Show>
    </UsageSummary>
  );
};
