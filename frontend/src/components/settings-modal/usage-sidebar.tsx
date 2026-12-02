import { type Component, For } from "solid-js";

import { kindDisplayLabel } from "~/lib/agentKind";
import {
  USAGE_KINDS,
  WINDOW_LONG_LABEL,
  type HarnessUsage,
  type UsageKind,
  type UsageWindowId,
  type WindowUsage,
} from "~/lib/usage";
import { updateUsageSidebarPreferences, usageSidebarPreferences } from "~/stores/usageStore";
import { UsageSummary, sidebarUsageRows } from "../sidebar/usage-strip";
import { SettingsPanel } from "./shared";

const ACTIVITY_PERIODS: UsageWindowId[] = ["five-hour", "today", "week"];
const CHECKBOX_CLASS = "focus-ring size-3.5 shrink-0 rounded-sm accent-foreground";

function sampleWindow(window: UsageWindowId, totalTokens: number): WindowUsage {
  return {
    window,
    startMs: 0,
    totals: {
      inputTokens: totalTokens,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      totalTokens,
      freshTokens: totalTokens,
      costUsd: 0,
      costEstimated: false,
      unpricedTokens: totalTokens,
      calls: 0,
    },
  };
}

function sampleHarnesses(): HarnessUsage[] {
  return USAGE_KINDS.map((kind) => ({
    kind,
    installed: true,
    fiveHour: sampleWindow("five-hour", 18_400),
    today: sampleWindow("today", 56_200),
    week: sampleWindow("week", 248_000),
    daily: [],
    projects: [],
    models: [],
    providerLimits: [],
    billing: { mode: "unknown", source: "Sample usage" },
    planWindows:
      kind === "opencode"
        ? []
        : [
            {
              kind: kind === "claude-code" ? "seven_day" : "spend",
              label: kind === "claude-code" ? "7d" : "spend",
              usedPercent: kind === "claude-code" ? 84 : 13,
              resetsAtMs: kind === "claude-code" ? Date.now() + 2 * 60 * 60 * 1000 : undefined,
              source: "measured",
              basis: "Sample usage",
              calibrationSamples: 0,
            },
          ],
  }));
}

export const UsageSidebarSettings: Component<{ enabled: boolean; warnPercent: number }> = (
  props,
) => {
  const preferences = usageSidebarPreferences;
  const samples = sampleHarnesses();
  const setVisible = (kind: UsageKind, visible: boolean) => {
    const hidden = preferences().hidden.filter((item) => item !== kind);
    updateUsageSidebarPreferences({ hidden: visible ? hidden : [...hidden, kind] });
  };

  return (
    <SettingsPanel title="Sidebar display">
      <div class="flex flex-wrap items-center gap-x-4 gap-y-3 px-3.5 py-3">
        <div class="min-w-0 flex-[1_1_13rem] space-y-3">
          <fieldset>
            <legend class="settings-row-title mb-1 font-medium">Show in sidebar</legend>
            <For each={USAGE_KINDS}>
              {(kind) => (
                <label class="flex min-h-6 cursor-pointer items-center gap-2 text-xs">
                  <input
                    type="checkbox"
                    class={CHECKBOX_CLASS}
                    checked={!preferences().hidden.includes(kind)}
                    onChange={(e) => setVisible(kind, e.currentTarget.checked)}
                  />
                  {kindDisplayLabel(kind)}
                </label>
              )}
            </For>
          </fieldset>
          <label class="flex min-h-6 cursor-pointer items-center gap-2 text-xs">
            <input
              type="checkbox"
              class={CHECKBOX_CLASS}
              checked={preferences().showResetTimes}
              onChange={(e) =>
                updateUsageSidebarPreferences({ showResetTimes: e.currentTarget.checked })
              }
            />
            Show reset times
          </label>
          <label class="flex flex-wrap items-center gap-x-3 gap-y-1">
            <span class="settings-row-title font-medium">Activity period</span>
            <select
              class="settings-control"
              value={preferences().period}
              onChange={(e) => {
                const period = ACTIVITY_PERIODS.find((value) => value === e.currentTarget.value);
                if (period) updateUsageSidebarPreferences({ period });
              }}
            >
              <For each={ACTIVITY_PERIODS}>
                {(period) => <option value={period}>{WINDOW_LONG_LABEL[period]}</option>}
              </For>
            </select>
          </label>
        </div>

        <figure
          aria-label="Bottom-left corner preview"
          class="mx-auto min-w-0 max-w-[22rem] flex-[1_1_15rem]"
        >
          <div class="grid min-h-36 grid-cols-[minmax(0,4fr)_minmax(0,1fr)] overflow-hidden rounded-md rounded-bl-[var(--pane-radius)] border border-border bg-canvas">
            <div class="flex min-w-0 flex-col justify-end">
              <UsageSummary
                harnesses={props.enabled ? sidebarUsageRows(samples) : []}
                warnPercent={props.warnPercent}
              />
            </div>
            <div
              aria-hidden="true"
              class="my-1 mr-1 rounded-[var(--pane-radius)] border border-border bg-terminal-bg"
            />
          </div>
          <figcaption class="mt-1.5 text-center text-[11px] text-muted-foreground">
            Bottom-left corner with sample usage
          </figcaption>
        </figure>
      </div>
    </SettingsPanel>
  );
};
