/**
 * Onboarding — the doppel step. Comes before the first project, so the
 * choice made here holds before doppel ever looks at anything.
 *
 * Says what doppel does, that it is a preview, what it costs and that
 * anything that acts waits for a click. Off until the switch here turns it
 * on, and the face beside it wakes up. Seeing this step counts as the
 * introduction, so the chat does not repeat it.
 */

import { type Component, createSignal, onMount } from "solid-js";
import { invoke } from "@tauri-apps/api/core";

import { doppelReact, markDoppelIntroRead, setDoppelEnabled } from "../lib/doppel";
import { DoppelFigure } from "./doppel-figure";
import { DoppelDisclaimer, DoppelPreviewTag } from "./doppel-parts";

/** The `[doppel]` table as `config_get` returns it (absent when all default). */
interface DoppelConfigSnapshot {
  enabled?: boolean;
}

export const OnboardingDoppelStep: Component<{ heading: string }> = (props) => {
  // Off until switched on: it spends the user's plan or credit.
  const [on, setOn] = createSignal(false);
  // Once the user flipped the switch, a late config read must not flip it back.
  let touched = false;

  onMount(() => {
    markDoppelIntroRead();
    void invoke<{ doppel?: DoppelConfigSnapshot } | null>("config_get")
      .then((cfg) => {
        if (!touched) setOn(cfg?.doppel?.enabled ?? false);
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
            doppel is a second you that keeps watching your projects while you work. It reads what
            your sessions finish with, checks GitHub, CI and your dependencies, and keeps a short
            list of what nobody is handling.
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

          <div>
            <div class="mb-1 text-[11px] uppercase tracking-wide">What waits for you</div>
            <p>
              Anything that acts waits for your click: a fix in a new worktree, an investigation by
              a stronger model, a health check against your servers, merging a pull request. When
              you keep saying yes to the same kind of thing, it asks once whether to do that on its
              own.
            </p>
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
            It is off until you switch it on, here or any time in Settings → doppel. The x² in the
            top right opens its chat; tell it there what you want it to do or leave alone.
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
