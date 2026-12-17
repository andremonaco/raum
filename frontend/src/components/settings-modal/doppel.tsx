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
 *
 * **Review setup** opens doppel's setup (`doppel-lifecycle.tsx`) from what
 * is saved, for every project or one, and saves only a reviewed change;
 * what it saved stays listed under the button until the setup opens again.
 * Switching doppel on for the first time, before the setup ever ran (no
 * levels in the preferences), goes through the same setup: the switch stays
 * a draft until its confirmation switches doppel on with it, and Cancel
 * leaves doppel off.
 */

import { type Component, Show, createSignal, onMount } from "solid-js";

import { type AgentKind, kindDisplayLabel } from "../../lib/agentKind";
import {
  type DoppelPreferences,
  type DoppelPreferencesPatch,
  allDoppelViews,
  configureDoppel,
  getDoppelPreferences,
  resetDoppel,
  setDoppelEnabled,
  takeFreshDoppelSetup,
} from "../../lib/doppel";
import type { DoppelSetupReceipt } from "../../lib/doppelPolicy";
import { doppelBilling } from "../../lib/doppelSetup";
import { projectStore } from "../../stores/projectStore";
import { initUsage, usageReport } from "../../stores/usageStore";
import { DoppelLifecycleSetup, DoppelSetupSaved } from "../doppel-lifecycle";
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
const MAX_U32 = 0xffffffff;

export const DoppelSection: Component = () => {
  const [preferences, setPreferences] = createSignal<DoppelPreferences>();
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  // The setup, open: to switch doppel on the first time, or to review it.
  const [setup, setSetup] = createSignal<"enable" | "review" | null>(
    takeFreshDoppelSetup() ? "enable" : null,
  );
  const [confirmReset, setConfirmReset] = createSignal(false);
  const [resetError, setResetError] = createSignal("");
  const reset = async () => {
    if (saving()) return;
    setSaving(true);
    setResetError("");
    try {
      await resetDoppel();
    } catch (e) {
      setResetError(`Could not reset doppel. ${String(e)}`);
      setSaving(false);
    }
  };
  // What the last confirmed setup saved, until the setup opens again.
  const [saved, setSaved] = createSignal<DoppelSetupReceipt | null>(null);

  const load = async () => {
    setError(null);
    try {
      const loaded: DoppelPreferences = await getDoppelPreferences();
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

  /** The setup ran: the levels are saved. The switch shows only once the
   *  preferences are read, so this is known before it can be flipped. */
  const setupRan = () => preferences()?.lifecycle != null;

  const switchOn = (enabled: boolean) => {
    if (enabled && !setupRan()) {
      openSetup("enable");
      return;
    }
    if (!enabled && setup() === "enable") {
      setSetup(null);
      return;
    }
    void save({ enabled });
  };
  const openSetup = (mode: "enable" | "review") => {
    setSaved(null);
    setSetup(mode);
  };
  const setupSaved = (receipt: DoppelSetupReceipt) => {
    setSaved(receipt);
    setSetup(null);
    void load();
  };
  const projects = () =>
    projectStore.items.filter((p) => !p.hidden).map((p) => ({ slug: p.slug, name: p.name }));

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
          const billing = () => doppelBilling(harness(), billingInfo());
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
                    description={
                      setup() === "enable"
                        ? "Confirm the setup below to switch it on. Until then it stays off."
                        : "Watches your projects in the background while raum is open."
                    }
                    checked={cfg().enabled || setup() === "enable"}
                    disabled={saving()}
                    onChange={switchOn}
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
              <SettingsPanel title="Setup">
                <Show
                  when={setup()}
                  fallback={
                    <div class="settings-list">
                      <div class="settings-row">
                        <span>
                          <span class="block settings-row-title">How much doppel does</span>
                          <span class="settings-description mt-0.5 block">
                            Each stage of your work, what it may do on its own, and what each
                            project allows. Nothing changes until you confirm a review.
                          </span>
                        </span>
                        <Button
                          size="sm"
                          variant="outline"
                          onClick={() => openSetup("review")}
                          data-testid="doppel-review-setup"
                        >
                          Review setup
                        </Button>
                      </div>
                      <Show when={saved()}>
                        {(receipt) => (
                          <div class="settings-row settings-description">
                            <DoppelSetupSaved receipt={receipt()} />
                          </div>
                        )}
                      </Show>
                    </div>
                  }
                >
                  {(mode) => (
                    <div class="px-3.5 py-3" data-testid="doppel-settings-setup">
                      <DoppelLifecycleSetup
                        enable={mode() === "enable"}
                        projects={mode() === "enable" ? undefined : projects()}
                        onSaved={setupSaved}
                        onCancel={() => setSetup(null)}
                      />
                    </div>
                  )}
                </Show>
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
                  </Show>
                  <DoppelWeekTotal />
                </div>
              </SettingsPanel>
              <DoppelProjectsPanel />
              <SettingsPanel title="Start over">
                <div class="settings-list">
                  <div class="settings-row">
                    <p class="settings-description">
                      Reset doppel for every project in this profile and run setup again.
                    </p>
                    <Button
                      size="sm"
                      variant="outline"
                      disabled={saving() || confirmReset()}
                      onClick={() => {
                        setResetError("");
                        setConfirmReset(true);
                      }}
                    >
                      Reset doppel…
                    </Button>
                  </div>
                  <Show when={confirmReset()}>
                    <div class="flex flex-col gap-3 p-3" role="group" aria-label="Confirm reset">
                      <p class="text-xs">
                        This permanently deletes doppel’s chats, memory, jobs, permissions, budgets
                        and project settings. You’ll lose its history and undo actions. Your files,
                        worktrees, terminal sessions and changes already made on GitHub stay as they
                        are.
                      </p>
                      <p class="text-xs">
                        raum will restart and open setup. doppel stays off until you confirm setup.
                      </p>
                      <Show when={resetError()}>
                        <p role="alert" class="text-xs text-destructive">
                          {resetError()}
                        </p>
                      </Show>
                      <div class="flex justify-end gap-2">
                        <Button
                          size="sm"
                          variant="outline"
                          disabled={saving()}
                          onClick={() => setConfirmReset(false)}
                        >
                          Cancel
                        </Button>
                        <Button
                          size="sm"
                          variant="destructive"
                          disabled={saving()}
                          onClick={() => void reset()}
                        >
                          Reset and restart raum
                        </Button>
                      </div>
                    </div>
                  </Show>
                </div>
              </SettingsPanel>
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
