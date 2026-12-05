/**
 * Settings → doppel. Only what cannot be said in the chat is set here: the
 * switch with what switching it on costs, the harness it runs on, and the
 * budget it may use, in the terms that harness is paid for (a share of the
 * plan on a subscription, dollars a day with an API key). How it is paid for
 * is not asked: raum reads it from the harness's own login, the same way the
 * usage meters do (`raum-core::usage::billing`). doppel paces its own work
 * inside that budget; how often it looks and how much it investigates is not
 * set anywhere. Below that, the projects with a switch each
 * (`doppel-project.tsx`); what doppel knows about a project is in that
 * project's own settings. Everything else, what to watch, what to leave
 * alone, how to behave, the user writes to doppel in the chat.
 */

import { type Component, Show, createSignal, onMount } from "solid-js";

import { type AgentKind, kindDisplayLabel } from "../../lib/agentKind";
import {
  type DoppelPreferences,
  type DoppelPreferencesPatch,
  allDoppelViews,
  configureDoppel,
  getDoppelPreferences,
  setDoppelEnabled,
} from "../../lib/doppel";
import type { BillingInfo } from "../../lib/usage";
import { initUsage, usageReport } from "../../stores/usageStore";
import { DoppelDisclaimer, DoppelPreviewTag } from "../doppel-parts";
import { HARNESS_ICONS } from "../icons";
import { Button } from "../ui/button";
import { Select, type SelectOption } from "../ui/select";
import { DoppelProjectsPanel } from "./doppel-project";
import { DoppelWeekTotal } from "./doppel-week";
import { SettingsPanel, ToggleRow } from "./shared";

type Backend = AgentKind | "auto";
/** The harnesses doppel can run on (`doppel::harness::HARNESSES`). */
const BACKENDS: SelectOption<Backend>[] = [
  { value: "auto", label: "Same as the project" },
  ...(["claude-code", "codex", "opencode"] as const).map((kind) => {
    const Icon = HARNESS_ICONS[kind];
    return { value: kind, label: kindDisplayLabel(kind), icon: () => <Icon mono /> };
  }),
];
/** How the harness is paid for, which decides what a budget is counted in.
 *  `unknown`: raum could not tell, so both budgets are offered. */
type Billing = "plan" | "api" | "unknown";

function billingOf(kind: AgentKind | null, info: BillingInfo | undefined): Billing {
  switch (info?.mode) {
    case "subscription":
    case "credits":
      return "plan";
    case "api":
      return "api";
    default:
      // OpenCode mixes providers and records each message's cost itself.
      return kind === "opencode" ? "api" : "unknown";
  }
}

const MAX_U32 = 0xffffffff;

export const DoppelSection: Component = () => {
  const [preferences, setPreferences] = createSignal<DoppelPreferences>();
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const load = async () => {
    setError(null);
    try {
      const loaded = await getDoppelPreferences();
      setPreferences(loaded);
    } catch (e) {
      setError(`Could not load doppel settings. ${String(e)}`);
    }
  };
  onMount(() => {
    void load();
    // How each harness is paid for comes with the usage report.
    void initUsage();
  });

  const save = async (patch: DoppelPreferencesPatch | { enabled: boolean }) => {
    const previous = preferences();
    if (!previous || saving()) return;
    setSaving(true);
    setError(null);
    const { harness, ...rest } = "harness" in patch ? patch : { ...patch, harness: undefined };
    setPreferences({
      ...previous,
      ...rest,
      harness: harness === undefined ? previous.harness : harness === "auto" ? null : harness,
    });
    try {
      if ("enabled" in patch) await setDoppelEnabled(patch.enabled);
      else await configureDoppel(patch);
    } catch (e) {
      setPreferences(previous);
      setError(`Could not save doppel settings. ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  /** The harness doppel runs on right now, whatever was picked. */
  const runningOn = () => allDoppelViews().find((v) => v.harness)?.harness ?? null;

  return (
    <div class="settings-page-content">
      <Show when={error()}>
        <div class="flex items-center gap-3">
          <p role="alert" class="text-xs text-destructive">
            {error()}
          </p>
          <Show when={!preferences()}>
            <Button size="sm" variant="outline" onClick={() => void load()}>
              Retry
            </Button>
          </Show>
        </div>
      </Show>
      <Show
        when={preferences()}
        fallback={
          <Show when={!error()}>
            <p role="status" class="text-xs text-muted-foreground">
              Loading doppel settings…
            </p>
          </Show>
        }
      >
        {(cfg) => {
          const harness = () => cfg().harness ?? runningOn();
          const billingInfo = () =>
            usageReport()?.harnesses.find((h) => h.kind === harness())?.billing;
          const billing = () => billingOf(harness(), billingInfo());
          // A dollar budget that is set stays in sight on a plan, too: hidden,
          // it would keep holding doppel back unseen.
          const showsDollars = () => billing() !== "plan" || cfg().daily_budget_cents > 0;
          return (
            <>
              <SettingsPanel
                title={
                  <>
                    General <DoppelPreviewTag />
                  </>
                }
              >
                <div class="settings-list">
                  <ToggleRow
                    label="Enable doppel"
                    description="Watches your projects in the background while raum is open."
                    checked={cfg().enabled}
                    disabled={saving()}
                    onChange={(enabled) => void save({ enabled })}
                  />
                  <div class="settings-row">
                    <DoppelDisclaimer class="settings-description text-foreground" />
                  </div>
                  <ToggleRow
                    label="Urgent desktop notifications"
                    description="A macOS banner for urgent findings while raum is in the background."
                    checked={cfg().banners}
                    disabled={saving()}
                    onChange={(banners) => void save({ banners })}
                  />
                </div>
              </SettingsPanel>
              <SettingsPanel title="Backend">
                <div class="settings-list">
                  <div class="settings-row">
                    <span>
                      <span class="block settings-row-title">Harness doppel runs on</span>
                      <span class="settings-description mt-0.5 block">
                        Its background work and the sessions it starts run here.
                      </span>
                    </span>
                    <Select
                      aria-label="Harness doppel runs on"
                      class="w-48 shrink-0"
                      options={BACKENDS}
                      value={cfg().harness ?? "auto"}
                      disabled={saving()}
                      onChange={(harness) => void save({ harness })}
                    />
                  </div>
                </div>
              </SettingsPanel>
              <SettingsPanel title="Budget">
                <div class="settings-list" data-testid="doppel-budget" data-billing={billing()}>
                  <Show when={billing() !== "api"}>
                    <NumberRow
                      label="Plan limit"
                      description="In percent of your plan. Above it, doppel's background work waits. 0 = no limit."
                      value={cfg().plan_ceiling_percent}
                      max={100}
                      disabled={saving()}
                      onChange={(plan_ceiling_percent) => void save({ plan_ceiling_percent })}
                    />
                  </Show>
                  <Show when={showsDollars()}>
                    <MoneyRow
                      label="Daily budget"
                      description="In dollars, across all projects. Once it is spent, doppel starts nothing on its own. 0 = no limit."
                      cents={cfg().daily_budget_cents}
                      disabled={saving()}
                      onChange={(daily_budget_cents) => void save({ daily_budget_cents })}
                    />
                    <Show when={(cfg().harness ?? runningOn()) === "codex"}>
                      <div class="settings-row">
                        <p class="settings-description text-foreground" role="note">
                          Codex does not report costs; raum estimates them from its token counts.
                        </p>
                      </div>
                    </Show>
                  </Show>
                  <DoppelWeekTotal />
                </div>
              </SettingsPanel>
              <DoppelProjectsPanel />
            </>
          );
        }}
      </Show>
    </div>
  );
};

const NumberRow: Component<{
  label: string;
  description?: string;
  value: number;
  max?: number;
  disabled: boolean;
  onChange: (value: number) => void;
}> = (props) => (
  <label class="settings-row">
    <span>
      <span class="block settings-row-title">{props.label}</span>
      <Show when={props.description}>
        <span class="settings-description mt-0.5 block">{props.description}</span>
      </Show>
    </span>
    <input
      type="number"
      aria-label={props.label}
      min={0}
      max={props.max ?? MAX_U32}
      step={1}
      class="settings-control w-24 shrink-0"
      value={props.value}
      disabled={props.disabled}
      onChange={(e) => {
        const input = e.currentTarget;
        const value = input.valueAsNumber;
        if (!input.validity.valid || !Number.isInteger(value)) input.value = String(props.value);
        else if (value !== props.value) props.onChange(value);
      }}
    />
  </label>
);

/** A dollar amount stored in cents; `0` means no limit. */
const MoneyRow: Component<{
  label: string;
  description: string;
  cents: number;
  disabled: boolean;
  onChange: (cents: number) => void;
}> = (props) => (
  <label class="settings-row">
    <span>
      <span class="block settings-row-title">{props.label}</span>
      <span class="settings-description mt-0.5 block">{props.description}</span>
    </span>
    <span class="flex shrink-0 items-center gap-1.5">
      <span class="settings-description" aria-hidden="true">
        $
      </span>
      <input
        type="number"
        aria-label={props.label}
        min={0}
        max={MAX_U32 / 100}
        step={0.01}
        class="settings-control w-24"
        value={(props.cents / 100).toFixed(2)}
        disabled={props.disabled}
        onChange={(e) => {
          const input = e.currentTarget;
          const cents = Math.round(input.valueAsNumber * 100);
          if (!input.validity.valid || !Number.isFinite(cents) || cents < 0) {
            input.value = (props.cents / 100).toFixed(2);
          } else if (cents !== props.cents) props.onChange(cents);
          else input.value = (props.cents / 100).toFixed(2);
        }}
      />
    </span>
  </label>
);
