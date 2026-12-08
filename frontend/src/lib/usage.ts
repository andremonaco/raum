/**
 * Harness usage — wire types mirroring `raum_core::usage` plus the pure
 * formatting / severity helpers the sidebar readout and the settings section
 * share. Kept free of Solid and Tauri imports so it is trivially testable.
 */

import type { AgentKind } from "./agentKind";

export type UsageWindowId = "five-hour" | "today" | "week";
export type BudgetLevel = "ok" | "warn" | "over";
export type UsageKind = Exclude<AgentKind, "shell">;

export interface UsageTotals {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  totalTokens: number;
  /** input + output + cache write — what token budgets measure. */
  freshTokens: number;
  costUsd: number;
  /** Any part of `costUsd` came from raum's price table (an estimate). */
  costEstimated: boolean;
  /** Tokens from models without a known price — not in `costUsd`. */
  unpricedTokens: number;
  calls: number;
  firstMs?: number;
  lastMs?: number;
}

export interface BudgetStatus {
  tokensLimit?: number;
  usdLimit?: number;
  tokensPercent?: number;
  usdPercent?: number;
  percent: number;
  level: BudgetLevel;
}

export interface WindowUsage {
  window: UsageWindowId;
  startMs: number;
  totals: UsageTotals;
  budget?: BudgetStatus;
}

export interface ProviderLimit {
  label: string;
  kind: string;
  usedPercent?: number;
  resetsAtMs?: number;
  windowMinutes?: number;
  reached: boolean;
  observedAtMs: number;
}

export interface HarnessUsage {
  kind: UsageKind;
  installed: boolean;
  fiveHour: WindowUsage;
  today: WindowUsage;
  week: WindowUsage;
  daily: { day: string; startMs: number; totals: UsageTotals }[];
  projects: { projectSlug?: string | null; totals: UsageTotals }[];
  models: { model: string; priced: boolean; totals: UsageTotals }[];
  providerLimits: ProviderLimit[];
  billing: BillingInfo;
  planWindows: PlanWindow[];
  liveSource?: LiveSourceStatus;
}

/** The on-demand exact reader (Claude probe / Codex app-server) and what it
 *  cost over the last seven days. */
export interface LiveSourceStatus {
  name: string;
  enabled: boolean;
  lastOkMs?: number;
  lastError?: string;
  runs7d: number;
  tokens7d: number;
  costUsd7d: number;
}

export type BillingMode = "subscription" | "api" | "credits" | "unknown";

export interface BillingInfo {
  mode: BillingMode;
  plan?: string;
  /** What the mode was derived from. */
  source: string;
  creditsBalance?: number;
}

/** measured: read from the harness within minutes; extrapolated: an older
 *  reading + local usage since; estimated: no reading in this window. */
export type ReadingSource = "measured" | "extrapolated" | "estimated";

export interface PlanWindow {
  kind: string;
  label: string;
  usedPercent: number;
  source: ReadingSource;
  basis: string;
  resetsAtMs?: number;
  windowStartMs?: number;
  observedAtMs?: number;
  /** Where the reading came from: `claude probe`, `codex app-server`, … */
  origin?: string;
  burnPercentPerHour?: number;
  runsOutAtMs?: number;
  usdPerPercent?: number;
  calibrationSamples: number;
}

export interface ContextFill {
  usedTokens: number;
  windowTokens: number;
  usedPercent: number;
  /** Window size inferred from the model id rather than reported. */
  estimated: boolean;
  observedAtMs: number;
}

export interface ChatUsage {
  raumSessionId?: string;
  harnessSessionId: string;
  kind: UsageKind;
  model?: string;
  totals: UsageTotals;
  context?: ContextFill;
  /** `[window label, percent of that window]`, estimated. */
  planShare: [string, number][];
}

export interface UsageReport {
  generatedAtMs: number;
  enabled: boolean;
  warnPercent: number;
  utcOffsetMinutes: number;
  harnesses: HarnessUsage[];
  chats: ChatUsage[];
}

/** `[usage.<harness>]` in config.toml (snake_case, exactly as serde writes it). */
export interface HarnessBudgets {
  five_hour_tokens?: number | null;
  five_hour_usd?: number | null;
  daily_tokens?: number | null;
  daily_usd?: number | null;
  weekly_tokens?: number | null;
  weekly_usd?: number | null;
}

export interface ModelPrice {
  input: number;
  output: number;
  cache_read?: number | null;
  cache_write?: number | null;
  cache_write_1h?: number | null;
}

/** `[usage]` in config.toml. */
export interface UsageConfig {
  enabled: boolean;
  warn_percent: number;
  claude_probe: boolean;
  claude_probe_minutes: number;
  codex_rate_limits: boolean;
  codex_rate_limits_minutes: number;
  claude_statusline: boolean;
  "claude-code": HarnessBudgets;
  codex: HarnessBudgets;
  opencode: HarnessBudgets;
  prices: Record<string, ModelPrice>;
}

export const USAGE_KINDS: readonly UsageKind[] = ["claude-code", "codex", "opencode"];

export const DEFAULT_USAGE_CONFIG: UsageConfig = {
  enabled: true,
  warn_percent: 80,
  claude_probe: true,
  claude_probe_minutes: 10,
  codex_rate_limits: true,
  codex_rate_limits_minutes: 3,
  claude_statusline: false,
  "claude-code": {},
  codex: {},
  opencode: {},
  prices: {},
};

/** Fill a possibly partial `config.usage` (serde omits it when default). */
export function normalizeUsageConfig(raw: Partial<UsageConfig> | null | undefined): UsageConfig {
  const r = raw ?? {};
  return {
    enabled: r.enabled ?? true,
    warn_percent: r.warn_percent ?? 80,
    claude_probe: r.claude_probe ?? true,
    claude_probe_minutes: r.claude_probe_minutes ?? 10,
    codex_rate_limits: r.codex_rate_limits ?? true,
    codex_rate_limits_minutes: r.codex_rate_limits_minutes ?? 3,
    claude_statusline: r.claude_statusline ?? false,
    "claude-code": { ...r["claude-code"] },
    codex: { ...r.codex },
    opencode: { ...r.opencode },
    prices: { ...r.prices },
  };
}

export const WINDOW_LABEL: Record<UsageWindowId, string> = {
  "five-hour": "5h",
  today: "today",
  week: "7d",
};

export const WINDOW_LONG_LABEL: Record<UsageWindowId, string> = {
  "five-hour": "last 5 hours",
  today: "today",
  week: "last 7 days",
};

export function usageKindLabel(kind: UsageKind): string {
  switch (kind) {
    case "claude-code":
      return "claude";
    case "codex":
      return "codex";
    case "opencode":
      return "opencode";
  }
}

const MINUTE_MS = 60_000;
const DAY_MS = 86_400_000;

/** Local time minus UTC at `ms`, in minutes, from the JS timezone database. */
export function localUtcOffsetAt(ms: number): number {
  return -new Date(ms).getTimezoneOffset();
}

/**
 * The local UTC offset over `[fromMs, toMs]` as `[from ms, offset minutes]`
 * transitions, first one at `fromMs` — what the backend needs to bucket
 * usage by local date across a daylight-saving change (it has no timezone
 * database). Sampled daily, each change pinned to its minute.
 */
export function utcOffsetTransitions(
  fromMs: number,
  toMs: number,
  offsetAt: (ms: number) => number = localUtcOffsetAt,
): [number, number][] {
  let prev = offsetAt(fromMs);
  const out: [number, number][] = [[fromMs, prev]];
  let prevMs = fromMs;
  while (prevMs < toMs) {
    const at = Math.min(prevMs + DAY_MS, toMs);
    const off = offsetAt(at);
    if (off !== prev) {
      let lo = prevMs;
      let hi = at;
      while (hi - lo > MINUTE_MS) {
        const mid = lo + Math.floor((hi - lo) / 2);
        if (offsetAt(mid) === prev) lo = mid;
        else hi = mid;
      }
      // Offsets change on a whole minute; at most one lies in (lo, hi].
      const minute = Math.floor(hi / MINUTE_MS) * MINUTE_MS;
      out.push([minute > lo ? minute : hi, off]);
      prev = off;
    }
    prevMs = at;
  }
  return out;
}

/** Compact token count: `999`, `12.3k`, `290M`, `1.0B`. */
export function formatTokens(n: number): string {
  if (!Number.isFinite(n) || n <= 0) return "0";
  const scaled = (value: number, suffix: string) =>
    `${value < 10 ? value.toFixed(1) : Math.round(value).toString()}${suffix}`;
  if (n < 1_000) return Math.round(n).toString();
  if (n < 999_500) return scaled(n / 1_000, "k");
  if (n < 999_500_000) return scaled(n / 1_000_000, "M");
  return scaled(n / 1_000_000_000, "B");
}

/** Compact USD: `$0.04`, `$4.10`, `$182`, `$1.2k`. */
export function formatUsd(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) return "$0";
  if (usd < 0.005) return "<$0.01";
  if (usd < 100) return `$${usd.toFixed(2)}`;
  if (usd < 1_000) return `$${Math.round(usd)}`;
  if (usd < 10_000) return `$${(usd / 1_000).toFixed(1)}k`;
  return `$${Math.round(usd / 1_000)}k`;
}

export function formatPercent(p: number): string {
  if (!Number.isFinite(p)) return "—";
  if (p >= 1000) return "999%+";
  return `${Math.floor(p)}%`;
}

/** The headline figure of a window: dollars when there is a cost to show,
 *  tokens otherwise (a model raum has no price for, or a subscription
 *  provider that records $0). */
export function primaryFigure(t: UsageTotals): string {
  if (t.totalTokens === 0) return "—";
  if (t.costUsd >= 0.005) return `${costPrefix(t)}${formatUsd(t.costUsd)}`;
  return `${formatTokens(t.totalTokens)} tok`;
}

/** "≈" when the dollar figure is (partly) an estimate. */
export function costPrefix(t: UsageTotals): string {
  return t.costEstimated ? "≈" : "";
}

const pad = (n: number) => n.toString().padStart(2, "0");
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/** Local time of a reset (or of a past reading): `14:30` within a day,
 *  `Thu 08:00` within a week, `12/24` beyond — in either direction, so a
 *  reading from three days ago does not pass for one from today. */
export function formatResetsAt(ms: number, nowMs: number = Date.now()): string {
  const d = new Date(ms);
  const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const delta = Math.abs(ms - nowMs);
  if (delta < 24 * 3_600_000) return hm;
  if (delta < 7 * 24 * 3_600_000) return `${WEEKDAYS[d.getDay()]} ${hm}`;
  return `${pad(d.getMonth() + 1)}/${pad(d.getDate())}`;
}

const RANK: Record<BudgetLevel, number> = { ok: 0, warn: 1, over: 2 };

export function maxLevel(a: BudgetLevel, b: BudgetLevel): BudgetLevel {
  return RANK[a] >= RANK[b] ? a : b;
}

export function windowsOf(h: HarnessUsage): WindowUsage[] {
  return [h.fiveHour, h.today, h.week];
}

/** The user budget that is furthest along, if any is set. */
export function tightestBudget(
  h: HarnessUsage,
): { window: UsageWindowId; status: BudgetStatus } | null {
  let best: { window: UsageWindowId; status: BudgetStatus } | null = null;
  for (const w of windowsOf(h)) {
    if (w.budget && (!best || w.budget.percent > best.status.percent)) {
      best = { window: w.window, status: w.budget };
    }
  }
  return best;
}

/** Level of a provider (plan) limit, judged with the same warn threshold. */
export function providerLevel(limit: ProviderLimit, warnPercent: number): BudgetLevel {
  if (limit.reached || (limit.usedPercent ?? 0) >= 100) return "over";
  if ((limit.usedPercent ?? 0) >= warnPercent) return "warn";
  return "ok";
}

/** The provider limit that is furthest along. */
export function tightestProviderLimit(h: HarnessUsage): ProviderLimit | null {
  let best: ProviderLimit | null = null;
  const score = (l: ProviderLimit) => (l.reached ? 1000 : (l.usedPercent ?? 0));
  for (const l of h.providerLimits) {
    if (!best || score(l) > score(best)) best = l;
  }
  return best;
}

/** One severity per harness row — the row's single coloured mark. */
export function harnessLevel(h: HarnessUsage, warnPercent: number): BudgetLevel {
  let level: BudgetLevel = tightestBudget(h)?.status.level ?? "ok";
  for (const l of h.providerLimits) level = maxLevel(level, providerLevel(l, warnPercent));
  return level;
}

/** Harnesses worth a row: installed, or with any usage this week. */
export function visibleHarnesses(report: UsageReport | null): HarnessUsage[] {
  if (!report?.enabled) return [];
  return report.harnesses.filter((h) => h.installed || h.week.totals.totalTokens > 0);
}

export interface BudgetCrossing {
  kind: UsageKind;
  window: UsageWindowId;
  level: Exclude<BudgetLevel, "ok">;
  status: BudgetStatus;
  totals: UsageTotals;
}

/**
 * Budgets that moved up a level between two reports. Without a previous
 * report (app start) only "over" counts, so a restart does not re-announce
 * every warning but an exceeded budget is still said out loud once.
 */
export function budgetCrossings(prev: UsageReport | null, next: UsageReport): BudgetCrossing[] {
  const out: BudgetCrossing[] = [];
  for (const h of next.harnesses) {
    const before = prev?.harnesses.find((p) => p.kind === h.kind);
    for (const w of windowsOf(h)) {
      const status = w.budget;
      if (!status || status.level === "ok") continue;
      const prevLevel: BudgetLevel | null = before
        ? (windowsOf(before).find((p) => p.window === w.window)?.budget?.level ?? "ok")
        : null;
      const crossed =
        prevLevel === null ? status.level === "over" : RANK[status.level] > RANK[prevLevel];
      if (crossed) {
        out.push({
          kind: h.kind,
          window: w.window,
          level: status.level,
          status,
          totals: w.totals,
        });
      }
    }
  }
  return out;
}

/** `$21.30 of $20.00` / `1.2M of 1.0M tokens` — whichever limit decides. */
export function describeBudget(status: BudgetStatus, totals: UsageTotals): string {
  const usdFirst =
    status.usdPercent !== undefined &&
    (status.tokensPercent === undefined || status.usdPercent >= status.tokensPercent);
  if (usdFirst && status.usdLimit !== undefined) {
    return `${costPrefix(totals)}${formatUsd(totals.costUsd)} of ${formatUsd(status.usdLimit)}`;
  }
  if (status.tokensLimit !== undefined) {
    return `${formatTokens(totals.freshTokens)} of ${formatTokens(status.tokensLimit)} tokens`;
  }
  return formatPercent(status.percent);
}

/** `27%` measured, `~27%` otherwise — an estimate must look like one. */
export function formatPlanPercent(w: PlanWindow): string {
  const pct = w.usedPercent >= 100 ? "100%" : formatPercent(w.usedPercent);
  return w.source === "measured" ? pct : `~${pct}`;
}

/** Where a plan-window figure comes from, for the details and tooltips. */
export function describePlanSource(w: PlanWindow, nowMs: number = Date.now()): string {
  const at = w.observedAtMs !== undefined ? formatResetsAt(w.observedAtMs, nowMs) : null;
  switch (w.source) {
    case "measured":
      return [at ? `measured ${at}` : "measured", w.origin].filter(Boolean).join(" · ");
    case "extrapolated":
      return `reading ${at ?? ""} + usage since`.replace("  ", " ");
    case "estimated":
      return w.calibrationSamples > 0
        ? `estimate · ${w.calibrationSamples} reading${w.calibrationSamples === 1 ? "" : "s"}`
        : "estimate";
  }
}

/** Plan window level against the warn threshold. */
export function planLevel(w: PlanWindow, warnPercent: number): BudgetLevel {
  if (w.usedPercent >= 100) return "over";
  if (w.usedPercent >= warnPercent) return "warn";
  return "ok";
}

/** The plan window closest to its limit (all-model windows first among
 *  equals, since a model-scoped one only blocks that model). */
export function tightestPlanWindow(h: HarnessUsage): PlanWindow | null {
  let best: PlanWindow | null = null;
  for (const w of h.planWindows) {
    if (!best || w.usedPercent > best.usedPercent) best = w;
  }
  return best;
}

/** Plan percentages are the right unit whenever the harness reports a plan
 *  or spend window (a subscription's 5h/7d, a credits plan's spend limit);
 *  API-key billing stays in dollars. */
export function showsPlanUnit(h: HarnessUsage): boolean {
  return h.billing.mode !== "api" && h.planWindows.length > 0;
}

export function billingLabel(b: BillingInfo): string {
  switch (b.mode) {
    case "subscription":
      return b.plan ? `plan · ${b.plan}` : "plan";
    case "api":
      return "API key";
    case "credits": {
      const parts = [
        "credits",
        b.plan,
        b.creditsBalance !== undefined ? `${b.creditsBalance.toFixed(2)} left` : null,
      ];
      return parts.filter(Boolean).join(" · ");
    }
    case "unknown":
      return "cost as recorded";
  }
}

/** `~08:58` when the pace runs a window out before it resets. */
export function runsOutLabel(w: PlanWindow, nowMs: number = Date.now()): string | null {
  if (w.runsOutAtMs === undefined) return null;
  return `out ~${formatResetsAt(w.runsOutAtMs, nowMs)}`;
}

export function chatFor(
  report: UsageReport | null,
  raumSessionId: string | undefined,
): ChatUsage | null {
  if (!report || !raumSessionId) return null;
  return (report.chats ?? []).find((c) => c.raumSessionId === raumSessionId) ?? null;
}

/** `claude probe · 13:05 · 12 runs, 8.3k tok, $0.002 (7d)` or its error. */
export function liveSourceLabel(s: LiveSourceStatus, nowMs: number = Date.now()): string {
  if (!s.enabled) return `${s.name} off`;
  const parts = [s.name];
  if (s.lastError) parts.push(`failed: ${s.lastError}`);
  else if (s.lastOkMs !== undefined) parts.push(formatResetsAt(s.lastOkMs, nowMs));
  else parts.push("not run yet");
  if (s.runs7d > 0) {
    parts.push(
      `${s.runs7d} run${s.runs7d === 1 ? "" : "s"}, ${formatTokens(s.tokens7d)} tok, ${formatUsd(s.costUsd7d)} (7d)`,
    );
  }
  return parts.join(" · ");
}
