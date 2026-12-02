/**
 * Onboarding — the Doppel step. Comes before the first project, so the
 * choice made here holds before Doppel ever looks at anything.
 *
 * Says what Doppel does, that it is a preview, what it costs (read from the
 * config so customised caps are shown as they are) and that anything that
 * acts waits for a click. On by default; the switch turns it off, and the
 * face beside it falls asleep. Seeing this step counts as the introduction,
 * so the popover does not repeat it.
 */

import { type Component, Show, createSignal, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { doppelReact, markDoppelIntroRead, setDoppelEnabled } from "../lib/doppel";
import { DoppelFigure } from "./doppel-figure";
import { DoppelPreviewTag } from "./doppel-parts";

/** The `[doppel]` numbers the step quotes, with the shipped defaults. */
export interface DoppelOnboardingFacts {
  enabled: boolean;
  dailyRunCap: number;
  dailyScoutCap: number;
  dailyStrongCap: number;
  planCeilingPercent: number;
}

/** Defaults from `docs/doppel.md` / `raum_core::config::DoppelConfig`. */
export const DOPPEL_DEFAULT_FACTS: DoppelOnboardingFacts = {
  enabled: true,
  dailyRunCap: 96,
  dailyScoutCap: 12,
  dailyStrongCap: 6,
  planCeilingPercent: 85,
};

/** The `[doppel]` table as `config_get` returns it (absent when all default). */
interface DoppelConfigSnapshot {
  enabled?: boolean;
  daily_run_cap?: number;
  daily_scout_cap?: number;
  daily_strong_cap?: number;
  plan_ceiling_percent?: number;
}

export function doppelOnboardingFacts(
  cfg: DoppelConfigSnapshot | undefined,
): DoppelOnboardingFacts {
  const d = DOPPEL_DEFAULT_FACTS;
  return {
    enabled: cfg?.enabled ?? d.enabled,
    dailyRunCap: cfg?.daily_run_cap ?? d.dailyRunCap,
    dailyScoutCap: cfg?.daily_scout_cap ?? d.dailyScoutCap,
    dailyStrongCap: cfg?.daily_strong_cap ?? d.dailyStrongCap,
    planCeilingPercent: cfg?.plan_ceiling_percent ?? d.planCeilingPercent,
  };
}

export const OnboardingDoppelStep: Component<{ heading: string }> = (props) => {
  const [facts, setFacts] = createSignal(DOPPEL_DEFAULT_FACTS);
  const [on, setOn] = createSignal(true);
  // Once the user flipped the switch, a late config read must not flip it back.
  let touched = false;

  onMount(() => {
    markDoppelIntroRead();
    void invoke<{ doppel?: DoppelConfigSnapshot } | null>("config_get")
      .then((cfg) => {
        const read = doppelOnboardingFacts(cfg?.doppel);
        setFacts(read);
        if (!touched) setOn(read.enabled);
      })
      .catch(() => undefined);
  });

  const toggle = (next: boolean) => {
    touched = true;
    setOn(next);
    if (next) doppelReact("cheer");
    void setDoppelEnabled(next).catch(() => setOn(!next));
  };

  return (
    <div data-testid="onboarding-doppel">
      <div class="mb-1 flex items-center gap-2">
        <h3 class="text-xs font-medium">{props.heading}</h3>
        <DoppelPreviewTag />
      </div>
      <div class="flex items-start gap-6">
        <div class="min-w-0 flex-1 space-y-3 text-xs text-muted-foreground">
          <p class="text-foreground">
            Doppel is a second you that keeps watching your projects while you work. It reads what
            your sessions finish with, checks GitHub, CI and your dependencies, and keeps a short
            list of what nobody is handling.
          </p>
          <p>It is a preview: it works, but how it behaves may still change between releases.</p>

          <div>
            <div class="mb-1 text-[11px] uppercase tracking-wide">What it costs</div>
            <ul class="space-y-1" data-testid="onboarding-doppel-costs">
              <li>
                It runs your own harness on a small model (claude-haiku-5-5 on Claude Code,
                gpt-6-luna on Codex), so it uses some of your plan.
              </li>
              <li>
                At most {facts().dailyRunCap} background looks a day across all projects,{" "}
                {facts().dailyScoutCap} dependency lookups a day, and {facts().dailyStrongCap}{" "}
                investigations by a stronger model per project a day.
              </li>
              <li>
                <Show when={facts().planCeilingPercent > 0}>
                  It holds back once {facts().planCeilingPercent}% of your plan is used.{" "}
                </Show>
                It only runs while raum is open.
              </li>
            </ul>
          </div>

          <div>
            <div class="mb-1 text-[11px] uppercase tracking-wide">What waits for you</div>
            <p>
              Anything that acts waits for your click: a fix in a new worktree, an investigation by
              a stronger model, a health check against your servers, merging a pull request. You can
              let it do some of these on its own later, in its Setup.
            </p>
          </div>

          <label class="flex w-fit cursor-pointer items-center gap-2 text-xs text-foreground">
            <input
              type="checkbox"
              role="switch"
              aria-label="Doppel"
              class="peer sr-only"
              checked={on()}
              onChange={(event) => toggle(event.currentTarget.checked)}
              data-testid="onboarding-doppel-switch"
            />
            <span
              aria-hidden="true"
              class="relative h-5 w-9 shrink-0 rounded-full bg-input peer-checked:bg-primary peer-focus-visible:ring-2 peer-focus-visible:ring-ring"
            >
              <span
                class="absolute left-0.5 top-0.5 size-4 rounded-full bg-background transition-transform"
                classList={{ "translate-x-4": on() }}
              />
            </span>
            <span>{on() ? "Doppel is on" : "Doppel is off"}</span>
          </label>
          <p class="text-[11px]">
            You can turn it off or pause it for one project any time, from the x² in the top right.
          </p>
        </div>
        <div
          class="grid h-32 w-32 shrink-0 place-items-center rounded-md bg-canvas text-foreground"
          aria-hidden="true"
        >
          <DoppelFigure class="w-24" depth={4} stage mood={on() ? "idle" : "asleep"} reacts />
        </div>
      </div>
    </div>
  );
};

export default OnboardingDoppelStep;
