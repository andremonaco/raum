/**
 * Usage settings — the `[usage]` table of config.toml.
 *
 * Per harness, an optional token and/or USD budget for the last 5 hours,
 * today and the last 7 days, plus the percentage at which the sidebar
 * readout starts warning. Budgets are soft: raum warns and never stops a
 * running session. Price overrides (`[usage.prices."<model>"]`) are
 * hand-edited in config.toml and passed through untouched.
 */

import { Component, For, Show, createSignal, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import {
  DEFAULT_USAGE_CONFIG,
  USAGE_KINDS,
  normalizeUsageConfig,
  usageKindLabel,
  type HarnessBudgets,
  type UsageConfig,
  type UsageKind,
} from "~/lib/usage";
import { saveUsageConfig } from "~/stores/usageStore";

import { ToggleRow } from "./shared";

type BudgetField = keyof HarnessBudgets;

const ROWS: { label: string; tokens: BudgetField; usd: BudgetField }[] = [
  { label: "Last 5 hours", tokens: "five_hour_tokens", usd: "five_hour_usd" },
  { label: "Today", tokens: "daily_tokens", usd: "daily_usd" },
  { label: "Last 7 days", tokens: "weekly_tokens", usd: "weekly_usd" },
];

const SUFFIX_MULTIPLIER: Record<string, number> = { k: 1e3, m: 1e6, b: 1e9 };

/** Parse a budget input: empty or non-positive clears the budget. Token
 *  budgets accept `k` / `m` / `b` suffixes (`500m` = 500 000 000). */
export function parseBudgetInput(raw: string, kind: "tokens" | "usd"): number | null {
  const s = raw
    .trim()
    .toLowerCase()
    .replace(/[,_\s$]/g, "");
  if (s === "") return null;
  const m = /^(\d+(?:\.\d+)?)([kmb])?$/.exec(s);
  if (!m) return null;
  const suffix = m[2];
  if (suffix && kind === "usd") return null;
  const mult = suffix ? (SUFFIX_MULTIPLIER[suffix] ?? 1) : 1;
  const value = Number.parseFloat(m[1] ?? "") * mult;
  if (!Number.isFinite(value) || value <= 0) return null;
  return kind === "tokens" ? Math.round(value) : Math.round(value * 100) / 100;
}

export const UsageSection: Component = () => {
  const [cfg, setCfg] = createSignal<UsageConfig>(DEFAULT_USAGE_CONFIG);
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  onMount(async () => {
    try {
      const full = await invoke<{ usage?: Partial<UsageConfig> }>("config_get");
      setCfg(normalizeUsageConfig(full.usage));
    } catch {
      // Tauri unavailable (tests) — keep defaults.
    }
  });

  async function persist(next: UsageConfig): Promise<void> {
    const previous = cfg();
    setCfg(next); // optimistic
    setSaving(true);
    setError(null);
    try {
      await saveUsageConfig(next);
    } catch (e) {
      console.warn("config_set_usage failed", e);
      setCfg(previous);
      setError(String(e));
    } finally {
      setSaving(false);
    }
  }

  const setBudget = (kind: UsageKind, field: BudgetField, value: number | null) => {
    const current = cfg();
    if ((current[kind][field] ?? null) === value) return;
    void persist({ ...current, [kind]: { ...current[kind], [field]: value } });
  };

  return (
    <div class="flex flex-col gap-4">
      <div class="flex flex-col gap-2">
        <h4 class="text-[10px] uppercase tracking-wider text-muted-foreground">Tracking</h4>
        <ToggleRow
          label="Track harness usage"
          description="Read token usage from the harnesses' own files on this machine (Claude Code and Codex transcripts, OpenCode's database) and show it at the bottom of the sidebar. Nothing is sent anywhere."
          checked={cfg().enabled}
          onChange={(v) => void persist({ ...cfg(), enabled: v })}
          disabled={saving()}
        />
        <ToggleRow
          label="Read Claude Code plan limits"
          description="Ask Claude Code for its exact 5-hour / weekly plan usage with a tiny headless run (Haiku, no tools, about 700 tokens — counted in the readout). Runs only while raum is focused, after Claude turns, at most once per interval below, or when you press refresh. Skipped for API-key logins."
          checked={cfg().claude_probe}
          onChange={(v) => void persist({ ...cfg(), claude_probe: v })}
          disabled={saving() || !cfg().enabled}
        />
        <IntervalRow
          label="Claude probe at most every"
          value={cfg().claude_probe_minutes}
          min={5}
          disabled={saving() || !cfg().enabled || !cfg().claude_probe}
          onCommit={(v) => void persist({ ...cfg(), claude_probe_minutes: v })}
        />
        <ToggleRow
          label="Read Codex plan and spend limits"
          description="Ask `codex app-server` for its rate limits (no model call): plan windows on ChatGPT plans, the spend limit and credit balance on credit-billed workspaces."
          checked={cfg().codex_rate_limits}
          onChange={(v) => void persist({ ...cfg(), codex_rate_limits: v })}
          disabled={saving() || !cfg().enabled}
        />
        <IntervalRow
          label="Codex read at most every"
          value={cfg().codex_rate_limits_minutes}
          min={1}
          disabled={saving() || !cfg().enabled || !cfg().codex_rate_limits}
          onCommit={(v) => void persist({ ...cfg(), codex_rate_limits_minutes: v })}
        />
        <ToggleRow
          label="Claude Code status-line tap (opt-in)"
          description="Launch Claude Code panes with `--settings` pointing at a status-line tap: exact per-chat context fill and a free plan reading after every reply. Your user-level status line is chained (project-level ones are not). Changes how Claude panes start; takes effect for panes started afterwards."
          checked={cfg().claude_statusline}
          onChange={(v) => void persist({ ...cfg(), claude_statusline: v })}
          disabled={saving() || !cfg().enabled}
        />
        <label
          class="flex items-center gap-3 rounded border border-border bg-card/30 px-3 py-2"
          classList={{ "opacity-50": !cfg().enabled }}
        >
          <span class="min-w-0 flex-1 text-xs text-foreground">Warn at</span>
          <input
            type="number"
            min="1"
            max="100"
            step="1"
            class="w-16 rounded border border-input bg-background px-2 py-1 font-mono text-[11px] text-foreground focus:border-ring focus:outline-none disabled:cursor-not-allowed disabled:opacity-50"
            value={cfg().warn_percent}
            disabled={saving() || !cfg().enabled}
            onChange={(e) => {
              const v = Math.min(
                100,
                Math.max(1, Number.parseInt(e.currentTarget.value, 10) || 80),
              );
              if (v !== cfg().warn_percent) void persist({ ...cfg(), warn_percent: v });
            }}
          />
          <span class="text-[10px] text-muted-foreground">% of a budget</span>
        </label>
      </div>

      <div class="flex flex-col gap-2" classList={{ "opacity-50": !cfg().enabled }}>
        <h4 class="text-[10px] uppercase tracking-wider text-muted-foreground">Budgets</h4>
        <p class="text-[10px] text-muted-foreground">
          Leave a field empty for no budget. Token budgets count input, output and cache tokens and
          accept k / m / b (e.g. <span class="font-mono">500m</span>). Budgets are soft: at 100 %
          raum warns clearly but never stops or blocks a running session. Claude Code and Codex
          dollars are estimates at API list prices (a subscription bills differently); OpenCode's
          are the cost it recorded.
        </p>
        <For each={USAGE_KINDS}>
          {(kind) => (
            <div
              class="rounded border border-border bg-card/30 px-3 py-2"
              data-testid={`usage-budgets-${kind}`}
            >
              <p class="mb-1.5 font-mono text-[11px] text-foreground">{usageKindLabel(kind)}</p>
              <div class="grid grid-cols-[minmax(0,1fr)_7rem_7rem] items-center gap-x-2 gap-y-1">
                <span />
                <span class="text-[9px] uppercase tracking-wider text-muted-foreground">
                  tokens
                </span>
                <span class="text-[9px] uppercase tracking-wider text-muted-foreground">usd</span>
                <For each={ROWS}>
                  {(row) => (
                    <>
                      <span class="text-[11px] text-muted-foreground">{row.label}</span>
                      <BudgetInput
                        kind="tokens"
                        label={`${usageKindLabel(kind)} ${row.label} token budget`}
                        value={cfg()[kind][row.tokens] ?? null}
                        disabled={saving() || !cfg().enabled}
                        onCommit={(v) => setBudget(kind, row.tokens, v)}
                      />
                      <BudgetInput
                        kind="usd"
                        label={`${usageKindLabel(kind)} ${row.label} USD budget`}
                        value={cfg()[kind][row.usd] ?? null}
                        disabled={saving() || !cfg().enabled}
                        onCommit={(v) => setBudget(kind, row.usd, v)}
                      />
                    </>
                  )}
                </For>
              </div>
            </div>
          )}
        </For>
        <Show when={Object.keys(cfg().prices).length > 0}>
          <p class="text-[10px] text-muted-foreground">
            Price overrides from config.toml:{" "}
            <span class="font-mono">{Object.keys(cfg().prices).join(", ")}</span>
          </p>
        </Show>
        <Show when={error()}>
          <p class="text-[10px] text-destructive">{error()}</p>
        </Show>
      </div>
    </div>
  );
};

const BudgetInput: Component<{
  kind: "tokens" | "usd";
  label: string;
  value: number | null;
  disabled: boolean;
  onCommit: (v: number | null) => void;
}> = (props) => (
  <input
    type="text"
    inputmode="decimal"
    aria-label={props.label}
    placeholder="—"
    class="w-full rounded border border-input bg-background px-2 py-1 font-mono text-[11px] text-foreground placeholder:text-foreground-dim focus:border-ring focus:outline-none disabled:cursor-not-allowed disabled:opacity-50"
    value={props.value ?? ""}
    disabled={props.disabled}
    onChange={(e) => {
      const parsed = parseBudgetInput(e.currentTarget.value, props.kind);
      e.currentTarget.value = parsed === null ? "" : String(parsed);
      props.onCommit(parsed);
    }}
  />
);

const IntervalRow: Component<{
  label: string;
  value: number;
  min: number;
  disabled: boolean;
  onCommit: (v: number) => void;
}> = (props) => (
  <label
    class="flex items-center gap-3 rounded border border-border bg-card/30 px-3 py-2"
    classList={{ "opacity-50": props.disabled }}
  >
    <span class="min-w-0 flex-1 text-xs text-foreground">{props.label}</span>
    <input
      type="number"
      min={props.min}
      step="1"
      aria-label={props.label}
      class="w-16 rounded border border-input bg-background px-2 py-1 font-mono text-[11px] text-foreground focus:border-ring focus:outline-none disabled:cursor-not-allowed disabled:opacity-50"
      value={props.value}
      disabled={props.disabled}
      onChange={(e) => {
        const v = Math.max(props.min, Number.parseInt(e.currentTarget.value, 10) || props.min);
        e.currentTarget.value = String(v);
        if (v !== props.value) props.onCommit(v);
      }}
    />
    <span class="text-[10px] text-muted-foreground">minutes</span>
  </label>
);
