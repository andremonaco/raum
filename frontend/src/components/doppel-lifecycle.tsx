/**
 * doppel's one-time setup: how much it takes off the developer's hands in
 * each stage of their work, from a request to production: the degree of
 * autonomy, one of four levels per stage (Tell me, Get it ready, Handle it,
 * Merge it). Requests, reviews and deploys offer only the first two;
 * releases and production stop at Handle it. Each level shows what the
 * developer would see at it, and each stage what doppel never does there.
 *
 * Shown in onboarding once doppel is switched on, and once in doppel's
 * space while the setup has not run. Saving is a click: handing doppel work
 * end to end is never implied by a screen the developer passed.
 */

import { type Component, createSignal, For, Index, Show } from "solid-js";

import {
  DOPPEL_SUGGESTED_LIFECYCLE,
  DOPPEL_WORK_STAGES,
  type DoppelLevel,
  type DoppelLifecycle,
  type DoppelWorkStage,
  doppelStageCanBeHandled,
  doppelStageCanBeMerged,
  setDoppelLifecycle,
} from "../lib/doppel";
import "./doppel-lifecycle.css";

const LEVELS: readonly { level: DoppelLevel; name: string; means: string }[] = [
  {
    level: "tell",
    name: "Tell me",
    means: "I watch, check what I find, and tell you when something needs you.",
  },
  {
    level: "prepare",
    name: "Get it ready",
    means: "I investigate and prepare the fix or the answer. You make the call.",
  },
  {
    level: "handle",
    name: "Handle it",
    means: "I push my fix and open the pull request. You merge it.",
  },
  {
    level: "merge",
    name: "Merge it",
    means: "I also merge it once its checks pass, when it is small and leaves CI alone.",
  },
];

interface StageCopy {
  name: string;
  what: string;
  /** What the developer would see in the chat, per level. */
  see: Partial<Record<DoppelLevel, string>>;
  never: string;
}

/** Examples of what doppel writes at each level. Illustrations, the same
 *  for everyone: no project of the developer's is named. */
const STAGES: Record<DoppelWorkStage, StageCopy> = {
  plan: {
    name: "Plan",
    what: "Issues and requests from people.",
    see: {
      tell: "Someone has waited four days for an answer on #122.",
      prepare:
        "I looked into #122: it is two files in the editor, about an hour for an agent. My notes are ready.",
    },
    never: "Answering anyone in your name, or starting work from what someone else wrote.",
  },
  build: {
    name: "Build",
    what: "What your agents finish in their sessions.",
    see: {
      tell: "The session on fix/booking stopped without testing an empty calendar.",
      prepare:
        "fix/booking left the empty calendar untested, and it fails. My fix is committed in a sandbox; pushing it waits for you.",
      handle:
        "fix/booking left the empty calendar untested. I added the test and the fix in #54; its checks pass, and it is yours to merge.",
      merge:
        "fix/booking left the empty calendar untested. I added the test and the fix, and merged #54 once its checks passed.",
    },
    never: "Changing a branch an agent works on.",
  },
  review: {
    name: "Review",
    what: "Pull requests waiting on someone.",
    see: {
      tell: "#91 waits for your review since Monday.",
      prepare:
        "I went through #91: checks pass, and a hard-coded rate table and the missing tests are worth a comment.",
    },
    never: "Approving, commenting on or changing someone else's pull request.",
  },
  test: {
    name: "Test",
    what: "Checks and CI.",
    see: {
      tell: "The hooks job fails on main since the action update.",
      prepare:
        "The hooks job fails on the new action version. My fix is committed in a sandbox; pushing it waits for you.",
      handle:
        "The hooks job failed on the new action version. My fix is in #93; its checks pass, and it is yours to merge.",
      merge:
        "The hooks job failed on the new action version. I merged my fix, #93, once its checks passed.",
    },
    never: "Skipping or switching off a check.",
  },
  release: {
    name: "Release",
    what: "Versions, changelogs, tags.",
    see: {
      tell: "Two tools set the version on main: the next release can get two numbers.",
      prepare: "Two tools set the version on main. My change keeps one; pushing it waits for you.",
      handle: "Two tools set the version on main. #44 keeps one; its checks pass.",
    },
    never: "Tagging or publishing a release.",
  },
  deploy: {
    name: "Deploy",
    what: "Getting it to where it runs.",
    see: {
      tell: "The production deploy of v1.7.0 failed: the registry token expired.",
      prepare:
        "The production deploy of v1.7.0 failed because the registry token expired. Which token, and where to renew it, is in my notes.",
    },
    never: "Deploying or rolling back.",
  },
  operate: {
    name: "Operate",
    what: "Production: errors, health, logs.",
    see: {
      tell: "The booking API returns 500s for empty calendars since 10:05.",
      prepare:
        "The booking API returns 500s for empty calendars since 10:05. My fix with a test is committed in a sandbox; pushing it waits for you.",
      handle:
        "The booking API returned 500s for empty calendars. My fix with a test is in #57; its checks pass.",
    },
    never: "Changing production or restarting anything. Each log I read, you allow once.",
  },
  maintain: {
    name: "Maintain",
    what: "Dependencies and security alerts.",
    see: {
      tell: "High alerts in js-yaml and zod. Both have fixed versions.",
      prepare:
        "js-yaml and zod are updated in a sandbox to close two high alerts; pushing it waits for you.",
      handle:
        "Six patch updates are green and wait for you to merge. js-yaml and zod are updated in #18 to close two high alerts.",
      merge:
        "Merged six patch updates once their checks passed, and #18, which updates js-yaml and zod to close two high alerts.",
    },
    never: "Merging a major upgrade, or any update whose checks fail.",
  },
};

const levelName = (level: DoppelLevel) => LEVELS.find((l) => l.level === level)!.name;

/** The level a stage can take: one that cannot be handled stays prepared,
 *  one that cannot be merged stays handled. */
const fit = (stage: DoppelWorkStage, level: DoppelLevel): DoppelLevel => {
  if ((level === "handle" || level === "merge") && !doppelStageCanBeHandled(stage)) {
    return "prepare";
  }
  return level === "merge" && !doppelStageCanBeMerged(stage) ? "handle" : level;
};

export const DoppelLifecycleSetup: Component<{
  /** The levels in force; the suggestion when the setup never ran. */
  initial?: DoppelLifecycle | null;
  /** After the levels were saved. */
  onSaved?: (levels: DoppelLifecycle) => void;
}> = (props) => {
  const start = props.initial ?? DOPPEL_SUGGESTED_LIFECYCLE;
  const [levels, setLevels] = createSignal<DoppelLifecycle>(
    Object.fromEntries(DOPPEL_WORK_STAGES.map((s) => [s, fit(s, start[s])])) as DoppelLifecycle,
  );
  const [at, setAt] = createSignal<DoppelWorkStage>("plan");
  const [saved, setSaved] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  const [failed, setFailed] = createSignal<string | null>(null);

  const stage = () => STAGES[at()];
  const choose = (level: DoppelLevel) => {
    setLevels((prev) => ({ ...prev, [at()]: level }));
    setSaved(false);
  };
  const step = (by: number) => {
    const i = DOPPEL_WORK_STAGES.indexOf(at()) + by;
    const next = DOPPEL_WORK_STAGES[i];
    if (next) setAt(next);
  };
  const save = async () => {
    setSaving(true);
    setFailed(null);
    try {
      await setDoppelLifecycle(levels());
      setSaved(true);
      props.onSaved?.(levels());
    } catch (err) {
      setFailed(String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <section class="doppel-lifecycle" data-testid="doppel-lifecycle">
      <div
        class="doppel-lifecycle-rail"
        role="tablist"
        aria-label="Stages of your work"
        onKeyDown={(event) => {
          if (event.key === "ArrowRight") step(1);
          else if (event.key === "ArrowLeft") step(-1);
          else return;
          event.preventDefault();
        }}
      >
        <For each={DOPPEL_WORK_STAGES}>
          {(key) => (
            <button
              type="button"
              role="tab"
              class="doppel-lifecycle-seg"
              aria-selected={at() === key}
              tabIndex={at() === key ? 0 : -1}
              data-level={levels()[key]}
              data-testid="doppel-lifecycle-stage"
              onClick={() => setAt(key)}
            >
              <span class="doppel-lifecycle-bar" aria-hidden="true" />
              <span class="doppel-lifecycle-name">{STAGES[key].name}</span>
              <span class="doppel-lifecycle-level">{levelName(levels()[key])}</span>
            </button>
          )}
        </For>
      </div>

      <div class="doppel-lifecycle-stage" role="tabpanel" aria-label={stage().name}>
        <div>
          <h4 class="doppel-lifecycle-title">{stage().name}</h4>
          <p class="doppel-lifecycle-what">{stage().what}</p>
          <div
            class="doppel-lifecycle-levels"
            role="radiogroup"
            aria-label={`${stage().name}: how much I do`}
          >
            <Index each={LEVELS.filter((l) => l.level in stage().see)}>
              {(l) => (
                <button
                  type="button"
                  role="radio"
                  class="doppel-lifecycle-choice"
                  aria-checked={levels()[at()] === l().level}
                  data-level={l().level}
                  data-testid="doppel-lifecycle-level"
                  onClick={() => choose(l().level)}
                >
                  <span class="doppel-lifecycle-glyph" aria-hidden="true" />
                  <span>
                    <b>{l().name}</b>
                    <span class="doppel-lifecycle-means">{l().means}</span>
                  </span>
                </button>
              )}
            </Index>
          </div>
          <p class="doppel-lifecycle-never" data-testid="doppel-lifecycle-never">
            <b>Never without you:</b> {stage().never}
          </p>
        </div>
        <div class="doppel-lifecycle-side">
          <h5>What you would see</h5>
          <p class="doppel-bubble doppel-lifecycle-see" data-side="doppel" data-wide="">
            {stage().see[levels()[at()]]}
          </p>
        </div>
      </div>

      <div class="doppel-lifecycle-foot">
        <p>
          Whatever the level, I never push to your main branch or force anything: what I merge goes
          through a pull request whose checks passed, and all of it stays inside your budget. Change
          it any time in the chat: “merge dependency updates”, “only tell me about deploys”, or ask
          “what do you handle?”.
        </p>
        <div class="doppel-lifecycle-actions">
          <Show when={failed()}>
            {(why) => (
              <span class="text-destructive" role="alert">
                {why()}
              </span>
            )}
          </Show>
          <Show when={at() !== "maintain"}>
            <button
              type="button"
              class="doppel-lifecycle-next"
              onClick={() => step(1)}
              data-testid="doppel-lifecycle-next"
            >
              Next: {STAGES[DOPPEL_WORK_STAGES[DOPPEL_WORK_STAGES.indexOf(at()) + 1]!].name}
            </button>
          </Show>
          <button
            type="button"
            class="doppel-lifecycle-save"
            disabled={saving() || saved()}
            onClick={() => void save()}
            data-testid="doppel-lifecycle-save"
          >
            {saved() ? "Saved" : "Use these"}
          </button>
        </div>
      </div>
    </section>
  );
};

export default DoppelLifecycleSetup;
