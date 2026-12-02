import { type Component, For, Show, createSignal, onMount } from "solid-js";

import {
  type DoppelAutonomy,
  type DoppelDependabotMerge,
  type DoppelPreferences,
  type DoppelPreferencesPatch,
  configureDoppel,
  getDoppelPreferences,
  setDoppelEnabled,
} from "../../lib/doppel";
import { DoppelPreviewTag } from "../doppel-parts";
import { Button } from "../ui/button";
import { SettingsPanel, ToggleRow } from "./shared";

type Choice<T> = { value: T; label: string };
const AUTONOMY: Choice<DoppelAutonomy>[] = [
  { value: "auto", label: "On its own" },
  { value: "ask", label: "When I click" },
  { value: "off", label: "Never" },
];
const HEALTH_CHECKS: Choice<DoppelAutonomy>[] = [
  { value: "auto", label: "On its own" },
  { value: "ask", label: "After I allow each" },
  { value: "off", label: "Never" },
];
const DEPENDABOT: Choice<DoppelDependabotMerge>[] = [
  { value: "off", label: "Never" },
  { value: "patch", label: "Patch updates" },
  { value: "minor", label: "Patch and minor updates" },
];

const MAX_U32 = 0xffffffff;
// The backend multiplies this cap by a project's tempo weight, at most six.
const MAX_BACKGROUND_RUNS = Math.floor(MAX_U32 / 6);

export const DoppelSection: Component = () => {
  const [preferences, setPreferences] = createSignal<DoppelPreferences>();
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);

  const load = async () => {
    setError(null);
    try {
      setPreferences(await getDoppelPreferences());
    } catch (e) {
      setError(`Could not load Doppel settings. ${String(e)}`);
    }
  };
  onMount(() => void load());

  const save = async (patch: DoppelPreferencesPatch | { enabled: boolean }) => {
    const previous = preferences();
    if (!previous || saving()) return;
    setSaving(true);
    setError(null);
    setPreferences({ ...previous, ...patch });
    try {
      if ("enabled" in patch) await setDoppelEnabled(patch.enabled);
      else await configureDoppel(patch);
    } catch (e) {
      setPreferences(previous);
      setError(`Could not save Doppel settings. ${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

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
              Loading Doppel settings…
            </p>
          </Show>
        }
      >
        {(cfg) => (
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
                  label="Enable Doppel"
                  description="Watch projects in the background while raum is open. Doppel uses your configured harnesses and their quota."
                  checked={cfg().enabled}
                  disabled={saving()}
                  onChange={(enabled) => void save({ enabled })}
                />
                <ToggleRow
                  label="Show urgent desktop notifications"
                  description="Show a macOS banner for urgent findings while raum is in the background. Requires banners in Settings → Notifications."
                  checked={cfg().banners}
                  disabled={saving()}
                  onChange={(banners) => void save({ banners })}
                />
                <NumberRow
                  label="Check connected services"
                  description="Minutes between checks for an active project. Use 0 to turn off scheduled checks."
                  value={cfg().heartbeat_minutes}
                  max={24 * 60}
                  disabled={saving()}
                  onChange={(heartbeat_minutes) => void save({ heartbeat_minutes })}
                />
              </div>
            </SettingsPanel>
            <SettingsPanel title="What Doppel may do">
              <div class="settings-list">
                <ChoiceRow
                  label="Investigate with a stronger model"
                  options={AUTONOMY}
                  value={cfg().research}
                  disabled={saving()}
                  onChange={(research) => void save({ research })}
                />
                <ChoiceRow
                  label="Fix in a new worktree and open a pull request"
                  options={AUTONOMY}
                  value={cfg().fix}
                  disabled={saving()}
                  onChange={(fix) => void save({ fix })}
                />
                <ChoiceRow
                  label="Run proposed read-only health checks"
                  options={HEALTH_CHECKS}
                  value={cfg().observe}
                  disabled={saving()}
                  onChange={(observe) => void save({ observe })}
                />
                <ChoiceRow
                  label="Merge Dependabot pull requests when all checks pass"
                  options={DEPENDABOT}
                  value={cfg().auto_merge_dependabot}
                  disabled={saving()}
                  onChange={(auto_merge_dependabot) => void save({ auto_merge_dependabot })}
                />
              </div>
            </SettingsPanel>
            <SettingsPanel title="Usage limits">
              <div class="settings-list">
                <NumberRow
                  label="Background model runs per day"
                  description="Shared across projects, with a small minimum per project."
                  value={cfg().daily_run_cap}
                  max={MAX_BACKGROUND_RUNS}
                  disabled={saving()}
                  onChange={(daily_run_cap) => void save({ daily_run_cap })}
                />
                <NumberRow
                  label="Stronger-model investigations per project per day"
                  value={cfg().daily_strong_cap}
                  disabled={saving()}
                  onChange={(daily_strong_cap) => void save({ daily_strong_cap })}
                />
                <NumberRow
                  label="Dependency research runs per day"
                  description="Shared across projects. Use 0 to turn off dependency research."
                  value={cfg().daily_scout_cap}
                  disabled={saving()}
                  onChange={(daily_scout_cap) => void save({ daily_scout_cap })}
                />
                <NumberRow
                  label="Hold back routine work at this percentage of plan usage"
                  description="Urgent findings and requests you make can still run. Use 0 to turn off this limit."
                  value={cfg().plan_ceiling_percent}
                  max={100}
                  disabled={saving()}
                  onChange={(plan_ceiling_percent) => void save({ plan_ceiling_percent })}
                />
              </div>
            </SettingsPanel>
          </>
        )}
      </Show>
    </div>
  );
};

function ChoiceRow<T extends string>(props: {
  label: string;
  options: Choice<T>[];
  value: T;
  disabled: boolean;
  onChange: (value: T) => void;
}) {
  return (
    <label class="settings-row">
      <span class="settings-row-title">{props.label}</span>
      <select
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
