/**
 * Harness usage store: mirrors the backend `UsageReport` (pushed via the
 * `usage-changed` event, pulled once on mount) and turns budget crossings
 * into a toast. Budgets are soft — the toast says so; nothing here touches a
 * running session.
 */

import { createSignal, untrack } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { toast } from "solid-sonner";

import {
  USAGE_KINDS,
  WINDOW_LONG_LABEL,
  budgetCrossings,
  describeBudget,
  usageKindLabel,
  utcOffsetTransitions,
  type BudgetCrossing,
  type UsageConfig,
  type UsageKind,
  type UsageReport,
  type UsageWindowId,
} from "../lib/usage";

const [report, setReport] = createSignal<UsageReport | null>(null);
const [loading, setLoading] = createSignal(false);

export const usageReport = report;
export const usageLoading = loading;

// Keep the device-local preferences saved by the former sidebar controls.
const SIDEBAR_PREFS_KEY = "raum.usage.sidebar";
const DEFAULT_SIDEBAR_PREFERENCES: UsageSidebarPreferences = {
  hidden: [],
  showResetTimes: true,
  period: "five-hour",
};

export interface UsageSidebarPreferences {
  hidden: UsageKind[];
  showResetTimes: boolean;
  period: UsageWindowId;
}

function readSidebarPreferences(): UsageSidebarPreferences {
  try {
    const raw = globalThis.localStorage?.getItem(SIDEBAR_PREFS_KEY);
    if (!raw) return DEFAULT_SIDEBAR_PREFERENCES;
    const saved: Partial<UsageSidebarPreferences> | null = JSON.parse(raw);
    const hidden = saved?.hidden;
    const period = saved?.period;
    return {
      hidden: Array.isArray(hidden) ? USAGE_KINDS.filter((kind) => hidden.includes(kind)) : [],
      showResetTimes: saved?.showResetTimes !== false,
      period: period === "today" || period === "week" ? period : "five-hour",
    };
  } catch {
    return DEFAULT_SIDEBAR_PREFERENCES;
  }
}

const [sidebarPreferences, setSidebarPreferences] = createSignal(readSidebarPreferences());

export const usageSidebarPreferences = sidebarPreferences;

export function updateUsageSidebarPreferences(patch: Partial<UsageSidebarPreferences>): void {
  const next = setSidebarPreferences((current) => ({ ...current, ...patch }));
  try {
    globalThis.localStorage?.setItem(SIDEBAR_PREFS_KEY, JSON.stringify(next));
  } catch {
    // Keep the in-memory preferences when storage is unavailable.
  }
}

/** Local time minus UTC, as the backend expects it. */
export function utcOffsetMinutes(): number {
  return -new Date().getTimezoneOffset();
}

/** The calendar arguments of `usage_report` / `usage_refresh`: the offset
 *  now, and its transitions from before the 7-day history to a year ahead,
 *  so the background refresh keeps local days right across a
 *  daylight-saving change without the frontend asking again. */
function calendarArgs(): { utcOffsetMinutes: number; utcOffsets: [number, number][] } {
  const now = Date.now();
  return {
    utcOffsetMinutes: utcOffsetMinutes(),
    utcOffsets: utcOffsetTransitions(now - 10 * 86_400_000, now + 400 * 86_400_000),
  };
}

function announce(c: BudgetCrossing): void {
  const who = usageKindLabel(c.kind);
  const when = WINDOW_LONG_LABEL[c.window];
  const what = describeBudget(c.status, c.totals);
  if (c.level === "over") {
    toast.warning(`${who} is over its budget for ${when}`, {
      description: `${what}. raum does not stop running sessions — this is a heads-up.`,
    });
  } else {
    toast(`${who} is near its budget for ${when}`, { description: what });
  }
}

/** Swap in a new report, announcing budgets that just crossed a level. */
export function applyUsageReport(next: UsageReport | null | undefined): void {
  // A mocked or older backend may answer with nothing usable.
  if (!next || !Array.isArray(next.harnesses)) return;
  // Event callbacks are not a tracked scope; read the previous value untracked.
  const prev = untrack(report);
  for (const crossing of budgetCrossings(prev, next)) announce(crossing);
  setReport(next);
}

let started = false;

/** Subscribe to `usage-changed` and pull the first report. Idempotent; a
 *  missing Tauri runtime (unit tests, storybook) leaves the store empty. */
export async function initUsage(): Promise<void> {
  if (started) return;
  started = true;
  try {
    await listen<UsageReport>("usage-changed", (ev) => applyUsageReport(ev.payload));
  } catch {
    // No Tauri event bus — nothing to subscribe to.
  }
  setLoading(true);
  try {
    applyUsageReport(await invoke<UsageReport>("usage_report", calendarArgs()));
  } catch {
    // Backend unavailable; the readout stays hidden.
  } finally {
    setLoading(false);
  }
}

export async function refreshUsage(): Promise<void> {
  if (loading()) return;
  setLoading(true);
  try {
    applyUsageReport(await invoke<UsageReport>("usage_refresh", calendarArgs()));
  } catch (e) {
    console.warn("usage_refresh failed", e);
  } finally {
    setLoading(false);
  }
}

/** Persist `[usage]` and adopt the re-evaluated report. */
export async function saveUsageConfig(usage: UsageConfig): Promise<void> {
  applyUsageReport(await invoke<UsageReport>("config_set_usage", { usage }));
}

/** Test hook. */
export function __resetUsageStoreForTests(): void {
  started = false;
  setReport(null);
  setLoading(false);
  setSidebarPreferences(readSidebarPreferences());
}
