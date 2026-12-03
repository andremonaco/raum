/**
 * Settings → doppel. Only what cannot be said in the chat is set here: the
 * switch with what switching it on costs, the harness it runs on, and the
 * budget it may use, in the terms that harness is paid for (a share of the
 * plan on a subscription, dollars a day with an API key). doppel paces its
 * own work inside that budget; how often it looks and how much it
 * investigates is not set anywhere. Below that, what it knows about one
 * project (`doppel-project.tsx`). Everything else, what to watch, what to
 * leave alone, how to behave, the user writes to doppel in the chat.
 */

import { type Component, For, Show, createSignal, onMount } from "solid-js";

import { type AgentKind, kindDisplayLabel } from "../../lib/agentKind";
import {
  type DoppelPreferences,
  type DoppelPreferencesPatch,
  allDoppelViews,
  configureDoppel,
  getDoppelPreferences,
  setDoppelEnabled,
} from "../../lib/doppel";
import { DoppelDisclaimer, DoppelPreviewTag } from "../doppel-parts";
import { Button } from "../ui/button";
import { DoppelProjectSection } from "./doppel-project";
import { SettingsPanel, ToggleRow } from "./shared";

type Choice<T> = { value: T; label: string };
type Backend = AgentKind | "auto";
/** The harnesses doppel can run on (`doppel::harness::HARNESSES`). */
const BACKENDS: Choice<Backend>[] = [
  { value: "auto", label: "Same as the project" },
  ...(["claude-code", "codex", "opencode"] as const).map((kind) => ({
    value: kind,
    label: kindDisplayLabel(kind),
  })),
];
/** How the harness is paid for, which decides what a budget is counted in. */
type Billing = "plan" | "api";
const BILLING: Choice<Billing>[] = [
  { value: "plan", label: "A subscription plan" },
  { value: "api", label: "An API key" },
];

const MAX_U32 = 0xffffffff;

export const DoppelSection: Component = () => {
  const [preferences, setPreferences] = createSignal<DoppelPreferences>();
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // Not stored: a saved dollar budget means an API key when the page opens.
  const [billingPicked, setBillingPicked] = createSignal<Billing>();

  const load = async () => {
    setError(null);
    try {
      const loaded = await getDoppelPreferences();
      setPreferences(loaded);
      // Decided once: typing 0 dollars later means no limit, not a subscription.
      setBillingPicked((picked) => picked ?? (loaded.daily_budget_cents > 0 ? "api" : "plan"));
    } catch (e) {
      setError(`Could not load doppel settings. ${String(e)}`);
    }
  };
  onMount(() => void load());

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

  // The spend is counted across every project, so any loaded view has it.
  const spentToday = () => allDoppelViews()[0]?.spentTodayUsd;
  const planUsed = () =>
    allDoppelViews().find((v) => v.planUsedPercent != null)?.planUsedPercent ?? null;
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
          const billing = (): Billing => billingPicked() ?? "plan";
          const pickBilling = (to: Billing) => {
            setBillingPicked(to);
            // A dollar budget left behind would keep holding doppel back unseen.
            if (to === "plan" && cfg().daily_budget_cents > 0) void save({ daily_budget_cents: 0 });
          };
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
                    description="Watch projects in the background while raum is open."
                    checked={cfg().enabled}
                    disabled={saving()}
                    onChange={(enabled) => void save({ enabled })}
                  />
                  <div class="settings-row">
                    <DoppelDisclaimer class="settings-description text-foreground" />
                  </div>
                  <ToggleRow
                    label="Show urgent desktop notifications"
                    description="Show a macOS banner for urgent findings while raum is in the background. Requires banners in Settings → Notifications."
                    checked={cfg().banners}
                    disabled={saving()}
                    onChange={(banners) => void save({ banners })}
                  />
                  <div class="settings-row">
                    <p class="settings-description" data-testid="doppel-settings-chat">
                      Everything else you tell doppel in the chat. It learns how you work by itself,
                      and when it does something you do not want, write it: "stop flagging
                      Dependabot PRs", "ask me before you fix anything". It keeps to that from then
                      on, and you can ask it any time what it was told and what it may do.
                    </p>
                  </div>
                </div>
              </SettingsPanel>
              <SettingsPanel title="Backend">
                <div class="settings-list">
                  <ChoiceRow
                    label="Harness doppel runs on"
                    description={`doppel's own background work and the sessions it starts run on this harness, with your login for it.${
                      runningOn() ? ` Right now: ${kindDisplayLabel(runningOn()!)}.` : ""
                    } One that is not installed is skipped.`}
                    options={BACKENDS}
                    value={cfg().harness ?? "auto"}
                    disabled={saving()}
                    onChange={(harness) => void save({ harness })}
                  />
                  <ChoiceRow
                    label="You pay for it with"
                    description="Decides what doppel's budget is counted in."
                    options={BILLING}
                    value={billing()}
                    disabled={saving()}
                    onChange={pickBilling}
                  />
                </div>
              </SettingsPanel>
              <SettingsPanel title="Budget">
                <div class="settings-list" data-testid="doppel-budget" data-billing={billing()}>
                  <Show
                    when={billing() === "api"}
                    fallback={
                      <NumberRow
                        label="Share of your plan doppel may use up to"
                        description={`In percent of the plan's fullest window, as the harness reports it. Above it doppel's background work waits; urgent findings and what you ask for still run. Use 0 for no limit.${
                          planUsed() == null ? "" : ` Your plan is ${planUsed()}% used right now.`
                        }`}
                        value={cfg().plan_ceiling_percent}
                        max={100}
                        disabled={saving()}
                        onChange={(plan_ceiling_percent) => void save({ plan_ceiling_percent })}
                      />
                    }
                  >
                    <MoneyRow
                      label="Dollars doppel may spend per day"
                      description={`Counted from the cost the harness reports for doppel's runs and the sessions it starts, across all projects. Once it is spent, nothing doppel starts on its own runs until the day rolls over; what you ask for still does. Use 0 for no limit.${
                        spentToday() == null
                          ? ""
                          : ` Spent in the last 24 hours: $${spentToday()!.toFixed(2)}.`
                      }`}
                      cents={cfg().daily_budget_cents}
                      disabled={saving()}
                      onChange={(daily_budget_cents) => void save({ daily_budget_cents })}
                    />
                    <Show when={(cfg().harness ?? runningOn()) === "codex"}>
                      <div class="settings-row">
                        <p class="settings-description text-foreground" role="note">
                          Codex does not report what a run costs, so a dollar budget cannot be
                          counted on it. Watch your usage in OpenAI's dashboard, or pick another
                          harness.
                        </p>
                      </div>
                    </Show>
                  </Show>
                  <div class="settings-row">
                    <p class="settings-description">
                      doppel paces itself inside this budget: how often it looks and how much it
                      investigates follows what is left, and how actively each project is worked on.
                      There is nothing else to set.
                    </p>
                  </div>
                </div>
              </SettingsPanel>
              <DoppelProjectSection />
            </>
          );
        }}
      </Show>
    </div>
  );
};

function ChoiceRow<T extends string>(props: {
  label: string;
  description?: string;
  options: Choice<T>[];
  value: T;
  disabled: boolean;
  onChange: (value: T) => void;
}) {
  return (
    <label class="settings-row">
      <span>
        <span class="block settings-row-title">{props.label}</span>
        <Show when={props.description}>
          <span class="settings-description mt-0.5 block">{props.description}</span>
        </Show>
      </span>
      <select
        aria-label={props.label}
        class="settings-control shrink-0 max-w-full"
        disabled={props.disabled}
        onChange={(e) => {
          const option = props.options.find(({ value }) => value === e.currentTarget.value);
          if (option && option.value !== props.value) props.onChange(option.value);
        }}
      >
        <For each={props.options}>
          {(option) => (
            <option value={option.value} selected={option.value === props.value}>
              {option.label}
            </option>
          )}
        </For>
      </select>
    </label>
  );
}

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
