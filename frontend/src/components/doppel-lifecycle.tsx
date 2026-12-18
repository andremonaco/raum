/**
 * doppel's setup: how much it takes off the developer's hands in each stage
 * of their work, from a request to production, and what else it may do on
 * its own. The same setup in onboarding and, once it ran, always under
 * Settings → doppel, for every project or for one project's own exceptions.
 *
 * Two steps. Choose, from what the scope starts from
 * (`loadDoppelSetupContext`): one of three starting points (Tell me, Get it
 * ready, Handle it; none merges), then one grid of every stage against the
 * same four levels, a stop wherever the stage can take the level (Merge it
 * is a choice per stage, never a starting point's), and the grants below
 * it, each a row with its dropdown. The bar at the bottom holds the one
 * button that saves, off until the choices name something to save; Discard
 * goes back to what is saved. Review: the backend's review of exactly the
 * draft those choices are (`previewDoppelSetup`): every field that changes,
 * the grants a starting point leaves as the owner set them, where doppel
 * would newly push or merge on its own and the cost; what it does in each
 * project, what holds it there and who does the work are folded below.
 * Every project's limits are edited in the review: a changed limit is part
 * of the draft, listed apart from the settings, and the review is made
 * again before it can be saved; a limit the backend refuses leaves the
 * review before it standing. Only the review's Save saves, and only the
 * draft that was reviewed, under its revision (`applyDoppelSetup`); a
 * review that went stale saves nothing and is made again. Back, Cancel or
 * leaving grants nothing and starts nothing. A first enable (`enable`)
 * switches doppel on with the same save.
 */

import {
  type Component,
  For,
  type JSX,
  Show,
  createMemo,
  createSignal,
  createUniqueId,
  onMount,
  untrack,
} from "solid-js";

import { kindDisplayLabel } from "../lib/agentKind";
import {
  DOPPEL_WORK_STAGES,
  type DoppelLevel,
  type DoppelLifecycle,
  type DoppelWeek,
  type DoppelWorkStage,
  fetchDoppelWeek,
} from "../lib/doppel";
import {
  DOPPEL_BUDGET_BOUNDS,
  type DoppelActionChange,
  type DoppelBudget,
  type DoppelBudgetField,
  type DoppelChoice,
  type DoppelField,
  type DoppelGrantDraft,
  type DoppelPreset,
  type DoppelProjectEffect,
  type DoppelScope,
  type DoppelSetupDraft,
  type DoppelSetupPreview,
  type DoppelSetupReceipt,
  applyDoppelSetup,
  isDoppelSetupError,
  previewDoppelSetup,
} from "../lib/doppelPolicy";
import {
  DOPPEL_ACTION_WORD,
  DOPPEL_AUTONOMY_WORD,
  DOPPEL_BUDGET_FIELDS,
  DOPPEL_GRANT_FIELD,
  DOPPEL_GRANT_LABEL,
  DOPPEL_LEVEL_NAME,
  DOPPEL_MERGE_RANGE_WORD,
  DOPPEL_REVIEW_ACTIONS,
  DOPPEL_SETUP_PRESETS,
  DOPPEL_SETUP_ROLE_WORD,
  DOPPEL_SETUP_SUGGESTED,
  DOPPEL_SET_BY_TEXT,
  DOPPEL_STAGE_NAME,
  DOPPEL_VERDICT_WORD,
  type DoppelGrantKey,
  type DoppelGrantValues,
  type DoppelSetupChoices,
  type DoppelSetupContext,
  doppelBilling,
  doppelBudgetChangeWords,
  doppelBudgetFits,
  doppelChangeWords,
  doppelDailyLimitWords,
  doppelFieldLabel,
  doppelFieldState,
  doppelFirstSetup,
  doppelFitLevel,
  doppelGrantChanged,
  doppelGrantChoice,
  doppelGrantValues,
  doppelIsGlobal,
  doppelLevelAtLeast,
  doppelOnItsOwn,
  doppelPlanLimitWords,
  doppelPresetKeeps,
  doppelPresetOf,
  doppelPresetRaises,
  doppelProjectLimits,
  doppelReasonText,
  doppelRecentCostWords,
  doppelRestores,
  doppelSameChoice,
  doppelSetupDraft,
  doppelSetupErrorWords,
  doppelShownLevels,
  doppelStageChoice,
  doppelStageLevel,
  doppelStageNotes,
  doppelStartingChoices,
  doppelSwitchesOn,
  doppelValueWords,
  doppelWaitsForWorker,
  loadDoppelSetupContext,
} from "../lib/doppelSetup";
import { usageReport } from "../stores/usageStore";
import { DoppelDisclaimer } from "./doppel-parts";
import { Select, type SelectOption } from "./ui/select";
import "./doppel-lifecycle.css";

/** The levels, in order: each does what the one before does, and more. */
const LEVELS: readonly { level: DoppelLevel; short: string; means: string }[] = [
  {
    level: "tell",
    short: "Reports",
    means: "I watch, check what I find, and tell you when something needs you.",
  },
  {
    level: "prepare",
    short: "Prepares a fix",
    means: "I investigate and prepare the fix or the answer. You make the call.",
  },
  {
    level: "handle",
    short: "Opens a pull request",
    means: "I push my fix and open the pull request. You merge it.",
  },
  {
    level: "merge",
    short: "Merges when green",
    means: "I also merge it once its checks pass, when it is small and leaves CI alone.",
  },
];

interface StageCopy {
  what: string;
  /** What the developer would see in the chat, per level. */
  see: Partial<Record<DoppelLevel, string>>;
  never: string;
}

/** Examples of what doppel writes at each level. Illustrations, the same
 *  for everyone: no project of the developer's is named. */
const STAGES: Record<DoppelWorkStage, StageCopy> = {
  plan: {
    what: "Issues and requests from people.",
    see: {
      tell: "Someone has waited four days for an answer on #122.",
      prepare:
        "I looked into #122: it is two files in the editor, about an hour for an agent. My notes are ready.",
    },
    never: "Answering anyone in your name, or starting work from what someone else wrote.",
  },
  build: {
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
    what: "Pull requests waiting on someone.",
    see: {
      tell: "#91 waits for your review since Monday.",
      prepare:
        "I went through #91: checks pass, and a hard-coded rate table and the missing tests are worth a comment.",
    },
    never: "Approving, commenting on or changing someone else's pull request.",
  },
  test: {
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
    what: "Versions, changelogs, tags.",
    see: {
      tell: "Two tools set the version on main: the next release can get two numbers.",
      prepare: "Two tools set the version on main. My change keeps one; pushing it waits for you.",
      handle: "Two tools set the version on main. #44 keeps one; its checks pass.",
    },
    never: "Tagging or publishing a release.",
  },
  deploy: {
    what: "Getting it to where it runs.",
    see: {
      tell: "The production deploy of v1.7.0 failed: the registry token expired.",
      prepare:
        "The production deploy of v1.7.0 failed because the registry token expired. Which token, and where to renew it, is in my notes.",
    },
    never: "Deploying or rolling back.",
  },
  operate: {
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

/** Stages a finished example is taken from first: code work. */
const FINISH_ORDER: readonly DoppelWorkStage[] = [
  "build",
  "test",
  "maintain",
  "release",
  "operate",
  "plan",
  "review",
  "deploy",
];

/** One example of work doppel would finish at these levels, and one where
 *  it would ask: the stage copy above, picked by level. */
function examples(levels: DoppelLifecycle): { finishes: string | null; asks: string } {
  const at = (s: DoppelWorkStage) => doppelFitLevel(s, levels[s]);
  const finished =
    FINISH_ORDER.find((s) => doppelLevelAtLeast(at(s), "handle")) ??
    FINISH_ORDER.find((s) => at(s) === "prepare");
  const asked =
    FINISH_ORDER.find((s) => at(s) === "prepare" && s !== finished) ??
    FINISH_ORDER.find((s) => at(s) === "tell") ??
    "plan";
  return {
    finishes: finished ? (STAGES[finished].see[at(finished)] ?? null) : null,
    asks: STAGES[asked].see[at(asked)] ?? STAGES[asked].see.tell!,
  };
}

/** The scope picker's value for every project's settings. */
const ALL = "*";

/** Refusals of a limit alone: the rest of the draft was fine. */
const BUDGET_REFUSALS: ReadonlySet<string> = new Set(["out_of_bounds", "budget_is_global"]);

export interface DoppelSetupProjectOption {
  slug: string;
  name: string;
}

/** The choices until what is saved is read: `initial`'s levels, or the
 *  suggested starting point. */
const placeholder = (initial: DoppelLifecycle | null | undefined): DoppelSetupChoices => ({
  preset: initial ? null : DOPPEL_SETUP_SUGGESTED,
  stages: {},
  grants: {},
  budget: {},
  enable: false,
});

export const DoppelLifecycleSetup: Component<{
  /** The levels to show until what is saved has been read. */
  initial?: DoppelLifecycle | null;
  /** The scope to start in; `null` (default) every project's settings. */
  projectSlug?: string | null;
  /** Projects the owner may pick as the scope instead (Settings). */
  projects?: readonly DoppelSetupProjectOption[];
  /** A first enable: confirming also switches doppel on. */
  enable?: boolean;
  /** After the reviewed draft was saved (or kept, unchanged). */
  onSaved?: (receipt: DoppelSetupReceipt) => void;
  /** Leaving without saving; without it there is no Cancel. */
  onCancel?: () => void;
}> = (props) => {
  const [scope, setScope] = createSignal<string | null>(untrack(() => props.projectSlug ?? null));
  const [context, setContext] = createSignal<DoppelSetupContext | null>(null);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [choices, setChoices] = createSignal<DoppelSetupChoices>(placeholder(props.initial));
  // The owner chose something here: what is saved, read again, keeps it.
  let touched = false;

  const [at, setAt] = createSignal<DoppelWorkStage>("plan");
  const [step, setStep] = createSignal<"choose" | "review">("choose");
  // The rendered review and the exact draft it authorizes change together.
  const [previewed, setPreviewed] = createSignal<{
    review: DoppelSetupPreview;
    draft: DoppelSetupDraft;
  } | null>(null);
  const review = () => previewed()?.review;
  const reviewed = () => previewed()?.draft;
  const [previewing, setPreviewing] = createSignal(false);
  const [applying, setApplying] = createSignal(false);
  const [failed, setFailed] = createSignal<string | null>(null);
  const [stale, setStale] = createSignal(false);
  const [receipt, setReceipt] = createSignal<DoppelSetupReceipt | null>(null);
  const [week, setWeek] = createSignal<DoppelWeek | null | undefined>(undefined);

  let reviewHeading: HTMLHeadingElement | undefined;
  let reviewButton: HTMLButtonElement | undefined;
  let previewSeq = 0;
  const headingId = createUniqueId();

  const enabling = () => (props.enable ?? false) && scope() === null;

  /** Take what is saved as the base, keeping what the owner chose here. */
  const rebase = (ctx: DoppelSetupContext) => {
    setContext(ctx);
    if (!touched) setChoices(doppelStartingChoices(ctx, enabling()));
    else if (doppelIsGlobal(ctx.scope) && !ctx.setUp && choices().preset === null) {
      // A first setup names every stage: what was shown is the suggestion.
      setChoices({ ...choices(), preset: DOPPEL_SETUP_SUGGESTED });
    }
  };

  const load = async (slug: string | null): Promise<DoppelSetupContext | null> => {
    setLoadError(null);
    try {
      const ctx = await loadDoppelSetupContext(slug);
      if (scope() !== slug) return null;
      if (!ctx) throw new Error("This version of raum cannot read doppel's setup.");
      rebase(ctx);
      return ctx;
    } catch (e) {
      if (scope() === slug)
        setLoadError(`Could not read your settings. ${doppelSetupErrorWords(e)}`);
      return null;
    }
  };
  onMount(() => void load(scope()));

  const levels = createMemo<DoppelLifecycle>(() => {
    const ctx = context();
    if (ctx) return doppelShownLevels(ctx, choices());
    const initial = props.initial;
    return Object.fromEntries(
      DOPPEL_WORK_STAGES.map((s) => [s, doppelFitLevel(s, initial?.[s] ?? "tell")]),
    ) as DoppelLifecycle;
  });
  const grants = createMemo<DoppelGrantValues | null>(() => {
    const ctx = context();
    return ctx ? doppelGrantValues(ctx, choices()) : null;
  });
  const preset = createMemo(() => {
    const ctx = context();
    return ctx ? doppelPresetOf(ctx, levels()) : choices().preset;
  });
  const maintainMerges = () => doppelFitLevel("maintain", levels().maintain) === "merge";

  /** The draft the choices are now. */
  const draft = (): DoppelSetupDraft | null => {
    const ctx = context();
    return ctx ? doppelSetupDraft(ctx, { ...choices(), enable: enabling() }) : null;
  };

  /** Choose, dropping a merge range Maintain no longer uses. */
  const choose = (next: DoppelSetupChoices) => {
    touched = true;
    setReceipt(null);
    const ctx = context();
    if (ctx && doppelStageLevel(ctx, next, "maintain") !== "merge") {
      const grants = { ...next.grants };
      delete grants.autoMergeDependabot;
      next = { ...next, grants };
    }
    setChoices(next);
  };
  const choosePreset = (id: DoppelPreset) => choose({ ...choices(), preset: id, stages: {} });
  const chooseLevel = (key: DoppelWorkStage, to: DoppelChoice<DoppelLevel>) => {
    const c = choices();
    const ctx = context();
    const rest = { ...c.stages };
    delete rest[key];
    const without = { ...c, stages: rest };
    // Choosing what it already is names nothing.
    const same = ctx ? doppelSameChoice(doppelStageChoice(ctx, without, key), to) : false;
    choose(same ? without : { ...c, stages: { ...rest, [key]: to } });
  };
  const chooseGrant = (key: DoppelGrantKey, to: DoppelChoice<unknown>) => {
    const c = choices();
    const ctx = context();
    const rest = { ...c.grants };
    delete rest[key];
    const without = { ...c, grants: rest };
    const same = ctx ? doppelSameChoice<unknown>(doppelGrantChoice(ctx, without, key), to) : false;
    const grants: DoppelGrantDraft = { ...rest };
    (grants as Record<string, unknown>)[key] = to;
    choose(same ? without : { ...c, grants });
  };

  const preview = async (d: DoppelSetupDraft) => {
    const seq = ++previewSeq;
    const before = previewed();
    setPreviewing(true);
    setFailed(null);
    try {
      const r = await previewDoppelSetup(d);
      if (seq !== previewSeq) return;
      if (!r) throw new Error("This version of raum cannot review doppel's setup.");
      setPreviewed({ review: r, draft: d });
    } catch (e) {
      if (seq !== previewSeq) return;
      if (before && isDoppelSetupError(e) && BUDGET_REFUSALS.has(e.kind)) {
        // Only the limit just typed was refused: the review before it, of
        // the limits it shows, stands.
        restoreBudget(before.draft);
        setPreviewed(before);
      } else setPreviewed(null);
      setFailed(`Could not prepare the review. ${doppelSetupErrorWords(e)}`);
    } finally {
      if (seq === previewSeq) setPreviewing(false);
    }
  };

  const toReview = () => {
    const d = draft();
    if (!d) return;
    setStale(false);
    setPreviewed(null);
    setStep("review");
    reviewHeading?.focus();
    void preview(d);
    void fetchDoppelWeek(scope()).then((w) => setWeek(w));
  };
  const back = () => {
    previewSeq++;
    setPreviewing(false);
    setPreviewed(null);
    setFailed(null);
    setStale(false);
    setStep("choose");
    reviewButton?.focus();
  };
  const cancel = () => {
    previewSeq++;
    props.onCancel?.();
  };
  /** The limits as chosen here, else as saved. */
  const budget = (): DoppelBudget | null => {
    const ctx = context();
    return ctx ? { ...ctx.budget, ...choices().budget } : null;
  };
  /** A limit changed in the review: it is part of the draft, so the review
   *  is made again before anything can be confirmed. */
  const changeBudget = (field: DoppelBudgetField, value: number) => {
    const c = choices();
    if (budget()?.[field] === value) return;
    choose({ ...c, budget: { ...c.budget, [field]: value } });
    const d = draft();
    if (d) void preview(d);
  };
  /** The limits back to the ones `reviewed` names. */
  const restoreBudget = (reviewed: DoppelSetupDraft) => {
    const limits: Partial<DoppelBudget> = {};
    for (const field of DOPPEL_BUDGET_FIELDS) {
      const value = reviewed[field];
      if (value != null) limits[field] = value;
    }
    choose({ ...choices(), budget: limits });
  };

  const finish = (done: DoppelSetupReceipt) => {
    // What was saved shows until it is read back as the new starting point.
    touched = false;
    setReceipt(done);
    setStep("choose");
    setPreviewed(null);
    void load(scope());
    props.onSaved?.(done);
  };

  const confirm = async () => {
    const p = previewed();
    if (!p || previewing() || applying()) return;
    // Nothing changes: nothing to write.
    if (p.review.unchanged) {
      finish({ scope: p.review.scope, changes: [], budget: [], unchanged: true });
      return;
    }
    setApplying(true);
    setFailed(null);
    try {
      finish(await applyDoppelSetup(p.draft, p.review.revision));
    } catch (e) {
      if (isDoppelSetupError(e) && e.kind === "stale") {
        // Nothing was written. Review the same choices against what is saved now.
        setStale(true);
        setPreviewed(null);
        const ctx = await load(scope());
        const next = ctx ? draft() : null;
        if (next) await preview(next);
        reviewHeading?.focus();
        return;
      }
      setFailed(`Could not save. ${doppelSetupErrorWords(e)}`);
    } finally {
      setApplying(false);
    }
  };

  const changeScope = (value: string) => {
    const slug = value === ALL ? null : value;
    if (slug === scope()) return;
    previewSeq++;
    touched = false;
    setScope(slug);
    setContext(null);
    setChoices(placeholder(null));
    setPreviewed(null);
    setStep("choose");
    setReceipt(null);
    void load(slug);
  };
  const scopeOptions = (): SelectOption<string>[] => [
    { value: ALL, label: "All projects" },
    ...(props.projects ?? []).map((p) => ({ value: p.slug, label: p.name })),
  ];
  const scopeName = () =>
    props.projects?.find((p) => p.slug === scope())?.name ?? scope() ?? "All projects";
  const project = () => scope() !== null;

  const stage = () => STAGES[at()];
  const stageChoice = (key: DoppelWorkStage): DoppelChoice<DoppelLevel> | null => {
    const ctx = context();
    if (ctx) return doppelStageChoice(ctx, choices(), key);
    return { set: levels()[key] };
  };
  const levelChecked = (key: DoppelWorkStage, level: DoppelLevel) => {
    const c = stageChoice(key);
    return c !== null && c !== "inherit" && doppelFitLevel(key, c.set) === level;
  };
  const everyLevel = (key: DoppelWorkStage) => {
    const ctx = context();
    const every = ctx ? doppelFieldState(ctx, { kind: "stage", stage: key })?.every : null;
    return every ? DOPPEL_LEVEL_NAME[doppelFitLevel(key, every as DoppelLevel)] : "not set";
  };
  const shownLevel = (s: DoppelWorkStage) => {
    const ctx = context();
    return ctx ? doppelStageLevel(ctx, choices(), s) : levels()[s];
  };
  /** A first setup of every project's settings, as far as is known. */
  const firstSetup = () => {
    const ctx = context();
    return ctx ? doppelFirstSetup(ctx) : !props.initial;
  };
  /** The choices name something to save. */
  const dirty = () => {
    const d = draft();
    return d !== null && Object.keys(d).length > 1;
  };
  /** Back to what is saved. */
  const discard = () => {
    const ctx = context();
    touched = false;
    setReceipt(null);
    setChoices(ctx ? doppelStartingChoices(ctx, enabling()) : placeholder(props.initial));
  };

  return (
    <section
      class="doppel-lifecycle"
      data-testid="doppel-lifecycle"
      data-step={step()}
      aria-label="doppel's setup"
    >
      <Show when={step() === "choose"}>
        <Show when={(props.projects?.length ?? 0) > 0 && !enabling()}>
          <div class="doppel-setup-scope">
            <span class="doppel-setup-label" aria-hidden="true">
              Applies to
            </span>
            <Select
              aria-label="Applies to"
              class="w-56"
              options={scopeOptions()}
              value={scope() ?? ALL}
              onChange={changeScope}
              data-testid="doppel-setup-scope"
            />
            <Show when={project()}>
              <span class="doppel-setup-muted" data-testid="doppel-setup-scope-note">
                Only what you set here differs from all projects.
              </span>
            </Show>
          </div>
        </Show>

        <div class="doppel-setup-start">
          <span class="doppel-setup-label" aria-hidden="true">
            Start from
          </span>
          <div
            class="doppel-setup-presets"
            role="radiogroup"
            aria-label="Start from"
            data-testid="doppel-setup-presets"
          >
            <For each={DOPPEL_SETUP_PRESETS}>
              {(p) => (
                <button
                  type="button"
                  role="radio"
                  class="doppel-setup-preset"
                  aria-checked={preset() === p.id}
                  data-preset={p.id}
                  data-testid="doppel-setup-preset"
                  onClick={() => choosePreset(p.id)}
                >
                  {p.name}
                  <Show when={p.id === DOPPEL_SETUP_SUGGESTED && firstSetup()}>
                    <span class="doppel-setup-tag">Suggested</span>
                  </Show>
                </button>
              )}
            </For>
          </div>
          <span class="doppel-setup-muted" data-testid="doppel-setup-preset-note">
            {DOPPEL_SETUP_PRESETS.find((p) => p.id === preset())?.means ??
              "Your own level for each stage."}
          </span>
        </div>

        <div class="doppel-matrix" role="group" aria-label="Stages of your work">
          <div class="doppel-matrix-head" data-project={project() ? "" : undefined}>
            <span />
            <div class="doppel-matrix-cols" aria-hidden="true">
              <For each={LEVELS}>
                {(l) => (
                  <span title={l.means}>
                    <b>{DOPPEL_LEVEL_NAME[l.level]}</b>
                    {l.short}
                  </span>
                )}
              </For>
            </div>
            <Show when={project()}>
              <span class="doppel-matrix-inherit-head" aria-hidden="true">
                All projects
              </span>
            </Show>
          </div>
          <For each={DOPPEL_WORK_STAGES}>
            {(key) => {
              const shown = () => shownLevel(key);
              const reached = () => LEVELS.findIndex((l) => l.level === shown());
              const stops = () => LEVELS.filter((l) => l.level in STAGES[key].see).length;
              const inherited = () => stageChoice(key) === "inherit";
              return (
                <div
                  class="doppel-matrix-row"
                  role="radiogroup"
                  aria-label={DOPPEL_STAGE_NAME[key]}
                  data-stage={key}
                  data-level={shown() ?? undefined}
                  data-current={at() === key ? "" : undefined}
                  data-inherited={inherited() ? "" : undefined}
                  data-project={project() ? "" : undefined}
                  data-testid="doppel-lifecycle-stage"
                >
                  <button
                    type="button"
                    class="doppel-matrix-name"
                    aria-pressed={at() === key}
                    data-testid="doppel-lifecycle-name"
                    onClick={() => setAt(key)}
                  >
                    <b>{DOPPEL_STAGE_NAME[key]}</b>
                    <span>{STAGES[key].what}</span>
                  </button>
                  <div
                    class="doppel-matrix-track"
                    style={{ "--stops": stops(), "--at": Math.max(reached(), 0) }}
                  >
                    <For each={LEVELS}>
                      {(l, i) => (
                        <Show
                          when={l.level in STAGES[key].see}
                          fallback={
                            <span
                              class="doppel-matrix-none"
                              title={`Never without you: ${STAGES[key].never}`}
                              aria-hidden="true"
                            />
                          }
                        >
                          <button
                            type="button"
                            role="radio"
                            class="doppel-matrix-stop"
                            aria-label={DOPPEL_LEVEL_NAME[l.level]}
                            aria-checked={levelChecked(key, l.level)}
                            title={l.means}
                            data-level={l.level}
                            data-reached={i() <= reached() ? "" : undefined}
                            data-at={shown() === l.level ? "" : undefined}
                            data-testid="doppel-lifecycle-level"
                            onClick={() => {
                              setAt(key);
                              chooseLevel(key, { set: l.level });
                            }}
                          >
                            <span class="doppel-matrix-dot" aria-hidden="true" />
                          </button>
                        </Show>
                      )}
                    </For>
                  </div>
                  <Show when={project()}>
                    <button
                      type="button"
                      role="radio"
                      class="doppel-matrix-stop doppel-matrix-inherit"
                      aria-label={`Like all projects, now ${everyLevel(key)}`}
                      aria-checked={inherited()}
                      title={`Like all projects, now ${everyLevel(key)}`}
                      data-level="inherit"
                      data-testid="doppel-lifecycle-level"
                      onClick={() => {
                        setAt(key);
                        chooseLevel(key, "inherit");
                      }}
                    >
                      <span class="doppel-matrix-dot" aria-hidden="true" />
                    </button>
                  </Show>
                </div>
              );
            }}
          </For>
        </div>

        <div
          class="doppel-matrix-detail"
          role="group"
          aria-label={`${DOPPEL_STAGE_NAME[at()]}: an example`}
          data-testid="doppel-lifecycle-detail"
        >
          <div>
            <h5>
              {DOPPEL_STAGE_NAME[at()]} at {DOPPEL_LEVEL_NAME[levels()[at()]]}, for example
            </h5>
            <p class="doppel-bubble doppel-lifecycle-see" data-side="doppel" data-wide="">
              {stage().see[levels()[at()]]}
            </p>
          </div>
          <div>
            <h5>Never without you</h5>
            <p class="doppel-lifecycle-never" data-testid="doppel-lifecycle-never">
              {stage().never}
            </p>
            <Show when={grants()}>
              {(g) => (
                <For
                  each={doppelStageNotes(
                    at(),
                    levels()[at()],
                    g(),
                    context()?.isolatedWorker ?? true,
                  )}
                >
                  {(note) => (
                    <p class="doppel-setup-note" data-testid="doppel-lifecycle-note">
                      {note}
                    </p>
                  )}
                </For>
              )}
            </Show>
          </div>
        </div>

        <GrantsPanel
          context={context()}
          choices={choices()}
          maintainMerges={maintainMerges()}
          loadError={loadError()}
          onRetry={() => void load(scope())}
          onChange={chooseGrant}
        />

        <Show when={receipt()}>{(r) => <DoppelSetupSaved receipt={r()} />}</Show>
        <div class="doppel-lifecycle-foot">
          <p class="doppel-setup-muted" data-testid="doppel-setup-background">
            I work only while raum is open, and never push to your default branch.
          </p>
          <div class="doppel-lifecycle-actions">
            <Show when={dirty() && !enabling()}>
              <span class="doppel-setup-muted" data-testid="doppel-setup-dirty">
                Unsaved changes
              </span>
            </Show>
            <Show
              when={props.onCancel}
              fallback={
                <Show when={dirty()}>
                  <button
                    type="button"
                    class="doppel-lifecycle-next"
                    onClick={discard}
                    data-testid="doppel-setup-discard"
                  >
                    Discard
                  </button>
                </Show>
              }
            >
              <button
                type="button"
                class="doppel-lifecycle-next"
                onClick={cancel}
                data-testid="doppel-setup-cancel"
              >
                Cancel
              </button>
            </Show>
            <button
              type="button"
              ref={(el) => {
                reviewButton = el;
              }}
              class="doppel-lifecycle-save"
              disabled={!context() || !dirty()}
              onClick={toReview}
              data-testid="doppel-lifecycle-review"
            >
              {enabling() ? "Review and switch on" : "Review and save"}
            </button>
          </div>
        </div>
      </Show>

      <Show when={step() === "review"}>
        <section
          class="doppel-setup-review"
          aria-labelledby={headingId}
          aria-busy={previewing() || applying()}
          data-testid="doppel-setup-review"
        >
          <h4
            id={headingId}
            ref={(el) => {
              reviewHeading = el;
            }}
            tabIndex={-1}
            class="doppel-lifecycle-title"
          >
            {enabling() ? "Switch doppel on?" : "Save these changes?"}
          </h4>
          <Show when={stale()}>
            <p class="doppel-setup-warn" role="alert" data-testid="doppel-setup-stale">
              Your settings changed while you were reviewing. Nothing was saved. This is the review
              against what is saved now: confirm it again if it is still what you want.
            </p>
          </Show>
          <Show when={failed()}>
            {(why) => (
              <p class="text-destructive" role="alert" data-testid="doppel-setup-failed">
                {why()}
              </p>
            )}
          </Show>
          <Show
            when={review()}
            fallback={
              <p role="status" class="doppel-setup-muted">
                {previewing() ? "Preparing the review…" : ""}
              </p>
            }
          >
            {(r) => (
              <ReviewBody
                review={r()}
                draft={reviewed()!}
                context={context()}
                levels={levels()}
                scopeName={scopeName()}
                week={week()}
                budget={budget()}
                busy={previewing() || applying()}
                onBudget={changeBudget}
              />
            )}
          </Show>
          <div class="doppel-setup-review-actions">
            <button
              type="button"
              class="doppel-lifecycle-next"
              onClick={back}
              data-testid="doppel-setup-back"
            >
              Back
            </button>
            <Show when={props.onCancel}>
              <button
                type="button"
                class="doppel-lifecycle-next"
                onClick={cancel}
                data-testid="doppel-setup-cancel"
              >
                Cancel
              </button>
            </Show>
            <button
              type="button"
              class="doppel-lifecycle-save"
              disabled={!review() || previewing() || applying()}
              onClick={() => void confirm()}
              data-testid="doppel-setup-confirm"
            >
              {applying()
                ? "Saving…"
                : review()?.unchanged
                  ? "Keep as it is"
                  : doppelSwitchesOn(review()?.changes ?? [])
                    ? "Switch on doppel"
                    : "Save"}
            </button>
          </div>
        </section>
      </Show>
    </section>
  );
};

/** What a save did, in words: the receipt of the setup. */
export const DoppelSetupSaved: Component<{ receipt: DoppelSetupReceipt }> = (props) => {
  const budget = () => props.receipt.budget ?? [];
  return (
    <div role="status" class="doppel-setup-saved" data-testid="doppel-setup-saved">
      <Show
        when={!props.receipt.unchanged && (props.receipt.changes.length > 0 || budget().length > 0)}
        fallback={<p>Kept as it was: nothing changed.</p>}
      >
        <p>Saved:</p>
        <ul class="doppel-setup-list">
          <For each={props.receipt.changes}>
            {(c) => (
              <li data-field={fieldKey(c.field)}>{doppelChangeWords(c, props.receipt.scope)}</li>
            )}
          </For>
          <For each={budget()}>
            {(c) => <li data-field={c.field}>{doppelBudgetChangeWords(c)}</li>}
          </For>
        </ul>
      </Show>
    </div>
  );
};

const fieldKey = (f: DoppelField): string => (f.kind === "stage" ? `stage:${f.stage}` : f.kind);

// ── The grants beside the levels ───────────────────────────────────────────

/** The dropdown's value for following every project's setting. */
const INHERIT = "inherit";

const AUTONOMY_OPTIONS = (["auto", "ask", "off"] as const).map((v) => ({
  value: v,
  label: DOPPEL_AUTONOMY_WORD[v],
}));
const WEB_OPTIONS = [
  { value: true, label: "Allowed" },
  { value: false, label: "Not allowed" },
];
const MERGE_OPTIONS = (["off", "patch", "minor"] as const).map((v) => ({
  value: v,
  label: DOPPEL_MERGE_RANGE_WORD[v],
}));

const GrantsPanel: Component<{
  context: DoppelSetupContext | null;
  choices: DoppelSetupChoices;
  maintainMerges: boolean;
  loadError: string | null;
  onRetry: () => void;
  onChange: (key: DoppelGrantKey, to: DoppelChoice<unknown>) => void;
}> = (props) => {
  const presetName = () =>
    DOPPEL_SETUP_PRESETS.find((p) => p.id === props.choices.preset)?.name ?? "This starting point";
  return (
    <section
      class="doppel-setup-grants"
      aria-label="What I may start on my own"
      data-testid="doppel-setup-grants"
    >
      <h4 class="doppel-setup-heading">What I may start on my own</h4>
      <Show
        when={props.context}
        fallback={
          <Show
            when={props.loadError}
            fallback={
              <p role="status" class="doppel-setup-muted">
                Reading your settings…
              </p>
            }
          >
            {(why) => (
              <p role="alert" class="text-destructive" data-testid="doppel-setup-load-failed">
                {why()}{" "}
                <button type="button" class="doppel-lifecycle-next" onClick={() => props.onRetry()}>
                  Retry
                </button>
              </p>
            )}
          </Show>
        }
      >
        {(ctx) => {
          const row = (
            key: DoppelGrantKey,
            options: readonly { value: unknown; label: string }[],
            extra?: { disabled?: boolean; note?: JSX.Element },
          ) => (
            <GrantChoice
              grant={key}
              options={options}
              choice={doppelGrantChoice(ctx(), props.choices, key)}
              every={
                doppelIsGlobal(ctx().scope)
                  ? null
                  : doppelValueWords(
                      DOPPEL_GRANT_FIELD[key],
                      doppelFieldState(ctx(), DOPPEL_GRANT_FIELD[key])?.every ?? null,
                    )
              }
              changed={doppelGrantChanged(ctx(), props.choices, key)}
              raised={doppelPresetRaises(ctx(), props.choices, key) ? presetName() : null}
              kept={doppelPresetKeeps(ctx(), props.choices, key) ? presetName() : null}
              disabled={extra?.disabled}
              note={extra?.note}
              onChange={(to) => props.onChange(key, to)}
            />
          );
          return (
            <>
              {row("research", AUTONOMY_OPTIONS)}
              {row("fix", AUTONOMY_OPTIONS, {
                note: (
                  <Show when={!ctx().isolatedWorker}>
                    <span data-testid="doppel-setup-no-worker">
                      Waits until an agent that can run a fix without pushing is installed.{" "}
                    </span>
                  </Show>
                ),
              })}
              {row("observe", AUTONOMY_OPTIONS)}
              {row("researchWeb", WEB_OPTIONS, {
                note: <span>No fix starts on its own from a report that used the web. </span>,
              })}
              {row("autoMergeDependabot", MERGE_OPTIONS, {
                disabled: !props.maintainMerges,
                note: (
                  <span data-testid="doppel-setup-merge-disclosure">
                    <Show when={props.maintainMerges} fallback="Set Maintain to Merge it first.">
                      Merged together in one pull request once green. I may comment “@dependabot
                      rebase” and re-run failed jobs once. Never a major upgrade.
                    </Show>
                  </span>
                ),
              })}
            </>
          );
        }}
      </Show>
    </section>
  );
};

const GrantChoice: Component<{
  grant: DoppelGrantKey;
  options: readonly { value: unknown; label: string }[];
  choice: DoppelChoice<unknown>;
  /** Every project's value, for a project's own; `null` offers no
   *  "Like every project". */
  every: string | null;
  changed: boolean;
  /** The starting point that proposes it. */
  raised: string | null;
  /** The starting point it is kept from. */
  kept: string | null;
  disabled?: boolean;
  note?: JSX.Element;
  onChange: (to: DoppelChoice<unknown>) => void;
}> = (props) => {
  const noteId = createUniqueId();
  /** The options as the dropdown's: values by their words. */
  const options = (): SelectOption<string>[] => [
    ...props.options.map((o) => ({ value: String(o.value), label: o.label })),
    ...(props.every === null ? [] : [{ value: INHERIT, label: `All projects: ${props.every}` }]),
  ];
  const value = () => (props.choice === "inherit" ? INHERIT : String(props.choice.set));
  return (
    <div
      class="doppel-setup-choice"
      role="group"
      aria-label={DOPPEL_GRANT_LABEL[props.grant]}
      aria-disabled={props.disabled ? "true" : undefined}
      data-testid="doppel-setup-grant"
      data-grant={props.grant}
      data-changed={props.changed ? "" : undefined}
    >
      <span class="doppel-setup-choice-text">
        <span class="doppel-setup-choice-label">{DOPPEL_GRANT_LABEL[props.grant]}</span>
        <span id={noteId} class="doppel-setup-muted">
          <Show when={props.raised}>
            {(preset) => <span data-testid="doppel-setup-raised">{preset()} needs this. </span>}
          </Show>
          <Show when={props.kept}>
            {(preset) => (
              <span data-testid="doppel-setup-kept">
                Stays as you set it; {preset()} would do it on its own.{" "}
              </span>
            )}
          </Show>
          {props.note}
        </span>
      </span>
      <Select
        aria-label={DOPPEL_GRANT_LABEL[props.grant]}
        class="w-56 shrink-0"
        options={options()}
        value={value()}
        disabled={props.disabled}
        onChange={(picked) =>
          props.onChange(
            picked === INHERIT
              ? "inherit"
              : { set: props.options.find((o) => String(o.value) === picked)!.value },
          )
        }
      />
    </div>
  );
};

// ── The review ─────────────────────────────────────────────────────────────

const WIDENED_WORDS: Partial<Record<string, string>> = {
  push: "push my fixes and open their pull requests",
  merge_fix: "merge my own fixes",
  merge_updates: "merge Dependabot updates",
};

/** One place a save would let doppel newly push or merge on its own. */
function widenedWords(project: DoppelProjectEffect, change: DoppelActionChange): string {
  const what = WIDENED_WORDS[change.action] ?? DOPPEL_ACTION_WORD[change.action].toLowerCase();
  const where = change.stage ? ` in ${DOPPEL_STAGE_NAME[change.stage]}` : "";
  const worker =
    !doppelOnItsOwn(change.after) && change.withWorker && doppelOnItsOwn(change.withWorker)
      ? ", once an agent that can run a fix that cannot push is installed"
      : "";
  return `${project.name}: I would ${what}${where} on my own${worker}.`;
}

const scopeWords = (scope: DoppelScope, name: string): string =>
  doppelIsGlobal(scope) ? "Every project, and every project you add" : `Only ${name}`;

const ReviewBody: Component<{
  review: DoppelSetupPreview;
  draft: DoppelSetupDraft;
  context: DoppelSetupContext | null;
  levels: DoppelLifecycle;
  scopeName: string;
  week: DoppelWeek | null | undefined;
  /** The limits as chosen, else as saved. */
  budget: DoppelBudget | null;
  busy: boolean;
  onBudget: (field: DoppelBudgetField, value: number) => void;
}> = (props) => {
  const example = () => examples(props.levels);
  const changes = () => props.review.changes.filter((c) => c.field.kind !== "enabled");
  const budget = () => props.review.budget ?? [];
  const widened = () =>
    props.review.projects.flatMap((p) => p.widened.map((change) => ({ project: p, change })));
  const presetName = () =>
    DOPPEL_SETUP_PRESETS.find((p) => p.id === props.draft.preset)?.name ?? "The starting point";
  return (
    <div class="doppel-setup-review-body">
      <div>
        <p data-testid="doppel-review-scope">
          <b>Applies to:</b> {scopeWords(props.review.scope, props.scopeName)}
        </p>
        <Show when={doppelSwitchesOn(props.review.changes)}>
          <p data-testid="doppel-review-enable">Confirming switches doppel on.</p>
        </Show>
        <Show when={props.review.unchanged}>
          <p data-testid="doppel-review-unchanged">
            Nothing changes: these are the settings in force, and keeping them grants nothing new.
          </p>
        </Show>
      </div>

      <Show when={changes().length > 0 || budget().length > 0}>
        <div>
          <h5>What changes</h5>
          <ul class="doppel-setup-list">
            <For each={changes()}>
              {(c) => (
                <li
                  data-testid="doppel-review-change"
                  data-field={fieldKey(c.field)}
                  data-direction={c.direction}
                >
                  {doppelChangeWords(c, props.review.scope)}
                  <Show when={doppelRestores(c)}>
                    <span class="doppel-setup-warn" data-testid="doppel-review-restores">
                      {" "}
                      You took this back before.
                    </span>
                  </Show>
                </li>
              )}
            </For>
            <For each={budget()}>
              {(c) => (
                <li
                  data-testid="doppel-review-budget-change"
                  data-field={c.field}
                  data-direction={c.direction}
                >
                  {doppelBudgetChangeWords(c)}
                  <Show when={c.direction === "raise"}>
                    <span class="doppel-setup-muted">
                      {" "}
                      I may spend more, every project together.
                    </span>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </div>
      </Show>

      <Show when={props.review.kept.length > 0}>
        <div data-testid="doppel-review-kept">
          <h5>Left as you set it</h5>
          <ul class="doppel-setup-list">
            <For each={props.review.kept}>
              {(f) => (
                <li data-field={fieldKey(f)}>
                  {doppelFieldLabel(f)}: stays{" "}
                  {doppelValueWords(
                    f,
                    props.context ? (doppelFieldState(props.context, f)?.effective ?? null) : null,
                  )}
                  . {presetName()} would do it on its own; restoring it is your choice under “What
                  else I may do on my own”.
                </li>
              )}
            </For>
          </ul>
        </div>
      </Show>

      <Show when={widened().length > 0}>
        <div data-testid="doppel-review-widened">
          <h5>New on my own</h5>
          <ul class="doppel-setup-list">
            <For each={widened()}>
              {(w) => (
                <li
                  class="doppel-setup-warn"
                  data-project={w.project.slug}
                  data-action={w.change.action}
                >
                  {widenedWords(w.project, w.change)}
                </li>
              )}
            </For>
          </ul>
        </div>
      </Show>

      <CostReview
        context={props.context}
        budget={props.budget}
        week={props.week}
        busy={props.busy}
        onBudget={props.onBudget}
      />

      <details class="doppel-setup-more" data-testid="doppel-review-more">
        <summary>What it means in each project</summary>
        <div data-testid="doppel-review-example">
          <h5>For example</h5>
          <p>
            <b>I would finish:</b>{" "}
            {example().finishes ?? "Nothing on my own: I tell you what I find."}
          </p>
          <p>
            <b>I would ask:</b> {example().asks}
          </p>
        </div>

        <div>
          <h5>Where it applies</h5>
          <Show
            when={props.review.projects.length > 0}
            fallback={
              <p class="doppel-setup-muted" data-testid="doppel-review-no-projects">
                No projects yet. These become the settings of every project you add.
              </p>
            }
          >
            <For each={props.review.projects}>
              {(p, i) => <ProjectReview project={p} open={i() === 0 || p.widened.length > 0} />}
            </For>
          </Show>
        </div>

        <Show when={props.context}>
          {(ctx) => (
            <div>
              <h5>Who does the work</h5>
              <ul class="doppel-setup-list">
                <For each={ctx().roles}>
                  {(role) => (
                    <li data-testid="doppel-review-role" data-role={role.role}>
                      <b>{DOPPEL_SETUP_ROLE_WORD[role.role]}:</b>{" "}
                      {role.harness === null
                        ? role.role === "fix"
                          ? "no installed agent can run a fix that cannot push, so I start none on my own"
                          : "no installed agent can"
                        : `${kindDisplayLabel(role.harness)}${role.model ? ` (${role.model})` : ""}`}
                      <Show when={role.fallback}>
                        <span class="doppel-setup-tag">fallback</span>
                        <span class="doppel-setup-muted">
                          {" "}
                          The agent investigations run on cannot run a fix that cannot push.
                        </span>
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            </div>
          )}
        </Show>
      </details>
    </div>
  );
};

const ProjectReview: Component<{ project: DoppelProjectEffect; open: boolean }> = (props) => {
  const p = () => props.project;
  const view = () => p().view;
  const limits = () => doppelProjectLimits(view());
  const changed = (stage: DoppelWorkStage | undefined, action: string) =>
    p().changed.find((c) => c.stage === stage && c.action === action);
  return (
    <details
      class="doppel-setup-project"
      open={props.open}
      data-testid="doppel-review-project"
      data-project={p().slug}
    >
      <summary>
        <b>{p().name}</b>
        <Show when={!view().enabled}>
          <span class="doppel-setup-tag">off</span>
        </Show>
        <Show when={view().paused}>
          <span class="doppel-setup-tag">paused: nothing runs here</span>
        </Show>
        <Show when={p().changed.length === 0}>
          <span class="doppel-setup-tag">no change here</span>
        </Show>
      </summary>
      <Show when={limits().length > 0}>
        <ul class="doppel-setup-list" data-testid="doppel-review-limits">
          <For each={limits()}>{(r) => <li data-code={r.code}>{doppelReasonText(r)}</li>}</For>
        </ul>
      </Show>
      <Show when={doppelWaitsForWorker(view())}>
        <p class="doppel-setup-muted" data-testid="doppel-review-waits">
          Some of it runs on its own only once an agent that can run a fix that cannot push is
          installed.
        </p>
      </Show>
      <table class="doppel-setup-table">
        <caption class="sr-only">What I do in {p().name}, per stage</caption>
        <thead>
          <tr>
            <th scope="col">Stage</th>
            <th scope="col">Level</th>
            <For each={DOPPEL_REVIEW_ACTIONS}>
              {(a) => <th scope="col">{DOPPEL_ACTION_WORD[a]}</th>}
            </For>
          </tr>
        </thead>
        <tbody>
          <For each={view().stages}>
            {(s) => (
              <tr data-stage={s.stage}>
                <th scope="row">{DOPPEL_STAGE_NAME[s.stage]}</th>
                <td>
                  {s.level ? DOPPEL_LEVEL_NAME[s.level] : "Not set"}
                  <Show when={s.setBy === "project" || s.setBy === "repo" || s.setBy === "legacy"}>
                    <span class="doppel-setup-muted"> · {DOPPEL_SET_BY_TEXT[s.setBy!]}</span>
                  </Show>
                </td>
                <For each={DOPPEL_REVIEW_ACTIONS}>
                  {(action) => {
                    const d = () => s.decisions.find((x) => x.action === action);
                    const was = () => changed(s.stage, action);
                    return (
                      <td
                        data-action={action}
                        data-verdict={d()?.verdict}
                        data-changed={was() ? "" : undefined}
                      >
                        {d() ? DOPPEL_VERDICT_WORD[d()!.verdict] : "—"}
                        <Show when={was()}>
                          {(c) => (
                            <span class="doppel-setup-muted">
                              {" "}
                              (was {DOPPEL_VERDICT_WORD[c().before]})
                            </span>
                          )}
                        </Show>
                      </td>
                    );
                  }}
                </For>
              </tr>
            )}
          </For>
        </tbody>
      </table>
      <ul class="doppel-setup-list" data-testid="doppel-review-project-actions">
        <For each={view().actions}>
          {(d) => (
            <li data-action={d.action} data-verdict={d.verdict}>
              {DOPPEL_ACTION_WORD[d.action]}: {DOPPEL_VERDICT_WORD[d.verdict]}
              <Show when={changed(undefined, d.action)}>
                {(c) => (
                  <span class="doppel-setup-muted"> (was {DOPPEL_VERDICT_WORD[c().before]})</span>
                )}
              </Show>
            </li>
          )}
        </For>
      </ul>
    </details>
  );
};

const CostReview: Component<{
  context: DoppelSetupContext | null;
  budget: DoppelBudget | null;
  week: DoppelWeek | null | undefined;
  busy: boolean;
  onBudget: (field: DoppelBudgetField, value: number) => void;
}> = (props) => {
  const triage = () => props.context?.roles.find((r) => r.role === "triage")?.harness ?? null;
  const billing = () =>
    doppelBilling(triage(), usageReport()?.harnesses.find((h) => h.kind === triage())?.billing);
  const budget = (): DoppelBudget => props.budget ?? { planCeilingPercent: 0, dailyBudgetCents: 0 };
  const showsPlan = () => billing() !== "api";
  // A dollar limit that is set stays in sight on a plan, too.
  const showsDollars = () => billing() !== "plan" || budget().dailyBudgetCents > 0;
  const edits = () => props.context !== null && doppelIsGlobal(props.context.scope);
  return (
    <div data-testid="doppel-review-cost" data-billing={billing()}>
      <h5>Cost and budget</h5>
      <DoppelDisclaimer class="doppel-setup-muted" />
      <p data-testid="doppel-review-billing">
        {billing() === "plan"
          ? "On your plan: my work uses a share of it."
          : billing() === "api"
            ? "On an API key: my work costs dollars."
            : "raum cannot tell whether you pay with a plan or an API key, so both limits apply."}
      </p>
      <p data-testid="doppel-review-recent">
        {props.week === undefined
          ? "Reading what the last days cost…"
          : doppelRecentCostWords(props.week)}
      </p>
      <Show when={showsPlan() && props.context?.planUsedPercent != null}>
        <p class="doppel-setup-muted">
          Your plan window is {props.context!.planUsedPercent}% used.
        </p>
      </Show>
      <Show
        when={edits()}
        fallback={
          <p class="doppel-setup-muted" data-testid="doppel-review-budget-shared">
            The budget is every project's: {doppelDailyLimitWords(budget().dailyBudgetCents)};{" "}
            {doppelPlanLimitWords(budget().planCeilingPercent).toLowerCase()}.
          </p>
        }
      >
        <div class="doppel-setup-budget">
          <Show when={showsPlan()}>
            <label class="doppel-setup-field">
              <span>
                <b>Plan threshold</b>
                <span class="doppel-setup-muted" data-testid="doppel-review-plan-limit">
                  {doppelPlanLimitWords(budget().planCeilingPercent)}.
                </span>
              </span>
              <span class="doppel-setup-input">
                <input
                  type="number"
                  aria-label="Plan threshold"
                  min={DOPPEL_BUDGET_BOUNDS.planCeilingPercent.min}
                  max={DOPPEL_BUDGET_BOUNDS.planCeilingPercent.max}
                  step={1}
                  value={budget().planCeilingPercent}
                  disabled={props.busy}
                  onChange={(e) => {
                    const input = e.currentTarget;
                    const value = input.valueAsNumber;
                    if (!doppelBudgetFits("planCeilingPercent", value)) {
                      input.value = String(budget().planCeilingPercent);
                    } else props.onBudget("planCeilingPercent", value);
                  }}
                />
                <span aria-hidden="true">%</span>
              </span>
            </label>
          </Show>
          <Show when={showsDollars()}>
            <label class="doppel-setup-field">
              <span>
                <b>Spending limit, rolling 24 hours</b>
                <span class="doppel-setup-muted" data-testid="doppel-review-daily-limit">
                  {doppelDailyLimitWords(budget().dailyBudgetCents)}. $0 is no limit.
                </span>
              </span>
              <span class="doppel-setup-input">
                <span aria-hidden="true">$</span>
                <input
                  type="number"
                  aria-label="Spending limit, rolling 24 hours"
                  min={DOPPEL_BUDGET_BOUNDS.dailyBudgetCents.min / 100}
                  max={DOPPEL_BUDGET_BOUNDS.dailyBudgetCents.max / 100}
                  step={0.01}
                  value={(budget().dailyBudgetCents / 100).toFixed(2)}
                  disabled={props.busy}
                  onChange={(e) => {
                    const input = e.currentTarget;
                    // 19.99 × 100 is 1998.9999… in floating point: rounded.
                    const cents = Math.round(input.valueAsNumber * 100);
                    if (!doppelBudgetFits("dailyBudgetCents", cents)) {
                      input.value = (budget().dailyBudgetCents / 100).toFixed(2);
                    } else props.onBudget("dailyBudgetCents", cents);
                  }}
                />
              </span>
            </label>
          </Show>
        </div>
      </Show>
    </div>
  );
};

export default DoppelLifecycleSetup;
