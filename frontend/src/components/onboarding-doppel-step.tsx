/**
 * Onboarding — the doppel step. Comes before the first project, so the
 * choice made here holds before doppel ever looks at anything.
 *
 * Says what doppel does, that it is a preview and what it costs. Off until
 * the switch here turns it on, and the face beside it wakes up; once on,
 * the one-time setup asks how much it takes off the developer's hands in
 * each stage of their work (`doppel-lifecycle.tsx`). Seeing this step
 * counts as the introduction, so the chat does not repeat it.
 */

import { type Component, createSignal, onMount, Show } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import {
  type DoppelLifecycle,
  doppelReact,
  markDoppelIntroRead,
  setDoppelEnabled,
} from "../lib/doppel";
import { DoppelFigure } from "./doppel-figure";
import { DoppelLifecycleSetup } from "./doppel-lifecycle";
import { DoppelDisclaimer, DoppelPreviewTag } from "./doppel-parts";

/** The `[doppel]` table as `config_get` returns it (absent when all default). */
interface DoppelConfigSnapshot {
  enabled?: boolean;
  lifecycle?: DoppelLifecycle;
}

export const OnboardingDoppelStep: Component<{ heading: string }> = (props) => {
  // Off until switched on: it spends the user's plan or credit.
  const [on, setOn] = createSignal(false);
  // The levels already saved, when this step is seen again.
  const [levels, setLevels] = createSignal<DoppelLifecycle | null>(null);
  const [read, setRead] = createSignal(false);
  // Once the user flipped the switch, a late config read must not flip it back.
  let touched = false;

  onMount(() => {
    markDoppelIntroRead();
    void invoke<{ doppel?: DoppelConfigSnapshot } | null>("config_get")
      .then((cfg) => {
        if (!touched) setOn(cfg?.doppel?.enabled ?? false);
        setLevels(cfg?.doppel?.lifecycle ?? null);
      })
      .catch(() => undefined)
      .finally(() => setRead(true));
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
            doppel is a second you that takes work off your hands while you work: what your sessions
            leave unfinished, failing checks, dependency updates, errors in production. It checks
            what it finds before it tells you, and only what it cannot settle reaches you.
          </p>
          <p>It is a preview: it works, but how it behaves may still change between releases.</p>

          <div>
            <div class="mb-1 text-[11px] uppercase tracking-wide">What it costs</div>
            <DoppelDisclaimer class="mb-1 text-foreground" />
            <ul class="space-y-1" data-testid="onboarding-doppel-costs">
              <li>
                It runs your own harness on a small model (claude-haiku-5-5 on Claude Code,
                gpt-6-luna on Codex), so it uses some of your plan or API credit.
              </li>
              <li>
                You give it a budget in Settings → doppel, a share of your plan or dollars a day,
                and it paces itself inside that: with less left it does less.
              </li>
              <li>It only runs while raum is open.</li>
            </ul>
          </div>

          <label class="flex w-fit cursor-pointer items-center gap-2 text-xs text-foreground">
            <input
              type="checkbox"
              role="switch"
              aria-label="doppel"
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
            <span>{on() ? "doppel is on" : "doppel is off"}</span>
          </label>
          <p class="text-[11px]">
            It is off until you switch it on, here or any time in Settings → doppel. Once it is on,
            you choose how much it takes off your hands in each stage of your work.
          </p>
        </div>
        <div
          class="grid h-32 w-32 shrink-0 place-items-center rounded-md bg-canvas text-foreground"
          aria-hidden="true"
        >
          <DoppelFigure class="w-24" depth={4} stage mood={on() ? "idle" : "asleep"} reacts />
        </div>
      </div>
      <Show when={on() && read()}>
        <div class="mt-6 border-t border-border-subtle pt-5" data-testid="onboarding-doppel-setup">
          <h4 class="mb-1 text-xs font-medium">What should I take off your hands?</h4>
          <p class="mb-4 text-xs text-muted-foreground">
            Your work, from a request to production. Set each stage once; I start from there.
          </p>
          <DoppelLifecycleSetup initial={levels()} onSaved={setLevels} />
        </div>
      </Show>
    </div>
  );
};

export default OnboardingDoppelStep;
