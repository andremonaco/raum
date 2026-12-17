/**
 * doppel's setup as one reviewed change: what the setup screen
 * (`components/doppel-lifecycle.tsx`) needs beside the review and the save
 * themselves, whose shapes live in `doppelPolicy.ts` and are not repeated
 * here.
 *
 * - `loadDoppelSetupContext` reads what one scope starts from
 *   (`doppel_setup_context`, `src-tauri/src/commands/doppel/setup.rs`): each
 *   field the setup edits with its own value, the value in force and the one
 *   every project has, plus the budget, the installed agents and who does
 *   which part of the work.
 * - The owner's choices (`DoppelSetupChoices`) become exactly one
 *   `DoppelSetupDraft` (`doppelSetupDraft`): the starting point picked, the
 *   stages and grants changed here, a first enable, and every project's
 *   limits where they differ from the saved ones. What the owner did not
 *   touch is not named, so it stays as it is. The backend reviews that draft
 *   (`previewDoppelSetup`), the limits apart from the settings
 *   (`DoppelSetupPreview.budget`), and saves it only under the review's
 *   revision (`applyDoppelSetup`).
 * - The backend supplies each preset's levels and grant changes. Local
 *   overrides take precedence until the draft is reviewed.
 */

import { invoke } from "@tauri-apps/api/core";

import type { AgentKind } from "./agentKind";
import {
  DOPPEL_WORK_STAGES,
  type DoppelAutonomy,
  type DoppelDependabotMerge,
  type DoppelLevel,
  type DoppelLifecycle,
  type DoppelWeek,
  type DoppelWorkStage,
  doppelStageCanBeHandled,
  doppelStageCanBeMerged,
} from "./doppel";
import {
  DOPPEL_BUDGET_BOUNDS,
  type DoppelAction,
  type DoppelBudget,
  type DoppelBudgetChange,
  type DoppelBudgetField,
  type DoppelChoice,
  type DoppelDecision,
  type DoppelEffectiveView,
  type DoppelField,
  type DoppelFieldChange,
  type DoppelGrantDraft,
  type DoppelPreset,
  type DoppelReason,
  type DoppelReasonCode,
  type DoppelScope,
  type DoppelSetBy,
  type DoppelSetupDraft,
  type DoppelValue,
  type DoppelVerdict,
  isDoppelSetupError,
} from "./doppelPolicy";
import type { BillingInfo } from "./usage";

// ── What a scope starts from (`doppel_setup_context`) ─────────────────────

/** One field the setup edits, as the scope reads it now. */
export interface DoppelFieldState {
  field: DoppelField;
  /** What the scope's own file says; `null`: a project follows every
   *  project's (or no setup set a level). */
  own: DoppelValue | null;
  /** What is in force in the scope. */
  effective: DoppelValue | null;
  /** What every project's setting says: what a project's own would follow
   *  again. */
  every: DoppelValue | null;
  /** Where `effective` comes from; `null` where no level is in force. */
  setBy: DoppelSetBy | null;
}

export type DoppelSetupRoleKind = "triage" | "investigate" | "fix";

/** Who does one part of the work. */
export interface DoppelSetupRole {
  role: DoppelSetupRoleKind;
  /** `null`: no installed agent can. */
  harness: AgentKind | null;
  /** `null`: the harness's own default model. */
  model: string | null;
  /** Another agent than the stronger one, because that one cannot run a fix
   *  that cannot push. */
  fallback: boolean;
}

export interface DoppelSetupContext {
  presets: Record<
    DoppelPreset,
    { levels: DoppelLifecycle; raises: DoppelField[]; kept: DoppelField[] }
  >;
  scope: DoppelScope;
  /** doppel's switch, every project's. */
  enabled: boolean;
  /** Every project's settings name a level for each stage: the setup ran. */
  setUp: boolean;
  /** `enabled`, the eight stages in order, then the five grants. */
  fields: DoppelFieldState[];
  /** Every project's limits as saved, whichever scope is edited. */
  budget: DoppelBudget;
  /** Some installed agent can run a fix that cannot push. */
  isolatedWorker: boolean;
  /** Triage, investigations, fixes. */
  roles: DoppelSetupRole[];
  /** How full the plan window is, as last read; `null` when unknown. */
  planUsedPercent: number | null;
}

/** What `projectSlug`'s own exceptions start from, or (`null`) every
 *  project's settings. Rejects with a `DoppelSetupError`. */
export const loadDoppelSetupContext = (projectSlug: string | null) =>
  invoke<DoppelSetupContext>("doppel_setup_context", { projectSlug });

const sameField = (a: DoppelField, b: DoppelField): boolean =>
  a.kind === b.kind && (a.kind !== "stage" || (b.kind === "stage" && a.stage === b.stage));

/** `field` as `context` reads it. */
export const doppelFieldState = (
  context: DoppelSetupContext,
  field: DoppelField,
): DoppelFieldState | undefined => context.fields.find((f) => sameField(f.field, field));

export const doppelIsGlobal = (scope: DoppelScope): boolean => scope.kind === "global";

/** Saving every project's settings before the setup ever ran: the draft
 *  names every stage, and a starting point may propose grants. */
export const doppelFirstSetup = (context: DoppelSetupContext): boolean =>
  doppelIsGlobal(context.scope) && !context.setUp;

// ── Grants ────────────────────────────────────────────────────────────────

/** The independent grants, by their draft names. */
export type DoppelGrantKey = keyof DoppelGrantDraft;

/** What each grant holds. */
export interface DoppelGrantValues {
  research: DoppelAutonomy;
  researchWeb: boolean;
  fix: DoppelAutonomy;
  observe: DoppelAutonomy;
  autoMergeDependabot: DoppelDependabotMerge;
}

export const DOPPEL_GRANT_KEYS: readonly DoppelGrantKey[] = [
  "research",
  "fix",
  "observe",
  "researchWeb",
  "autoMergeDependabot",
];

export const DOPPEL_GRANT_FIELD: Record<DoppelGrantKey, DoppelField> = {
  research: { kind: "research" },
  researchWeb: { kind: "research_web" },
  fix: { kind: "fix" },
  observe: { kind: "observe" },
  autoMergeDependabot: { kind: "auto_merge_dependabot" },
};

// ── Starting points ───────────────────────────────────────────────────────

export const DOPPEL_SETUP_PRESETS: readonly {
  id: DoppelPreset;
  name: string;
  means: string;
}[] = [
  {
    id: "tell_me",
    name: "Tell me",
    means: "I watch, triage and tell you. Every investigation and fix waits for your click.",
  },
  {
    id: "get_it_ready",
    name: "Get it ready",
    means: "I investigate and prepare fixes in a sandbox. Pushing a fix waits for your Allow.",
  },
  {
    id: "handle_it",
    name: "Handle it",
    means: "I also push eligible fixes and open their pull requests. You merge them.",
  },
];

/** What a first setup starts from. */
export const DOPPEL_SETUP_SUGGESTED: DoppelPreset = "get_it_ready";

/** The level a stage can take (`WorkStage::most`): one that cannot be
 *  handled stays prepared, one that cannot be merged stays handled. */
export function doppelFitLevel(stage: DoppelWorkStage, level: DoppelLevel): DoppelLevel {
  if ((level === "handle" || level === "merge") && !doppelStageCanBeHandled(stage)) {
    return "prepare";
  }
  return level === "merge" && !doppelStageCanBeMerged(stage) ? "handle" : level;
}

/** The starting point these levels are, if any. */
export function doppelPresetOf(
  context: DoppelSetupContext,
  levels: Partial<DoppelLifecycle>,
): DoppelPreset | null {
  return (
    DOPPEL_SETUP_PRESETS.map((p) => p.id).find((id) => {
      const preset = context.presets[id].levels;
      return DOPPEL_WORK_STAGES.every((s) => {
        const level = levels[s];
        return level !== undefined && doppelFitLevel(s, level) === preset[s];
      });
    }) ?? null
  );
}

const LEVEL_RANK: Record<DoppelLevel, number> = { tell: 0, prepare: 1, handle: 2, merge: 3 };

export const doppelLevelAtLeast = (level: DoppelLevel, least: DoppelLevel): boolean =>
  LEVEL_RANK[level] >= LEVEL_RANK[least];

// ── The owner's choices, and the one draft they are ───────────────────────

/** The limits, in the order a review lists them (`BudgetField::ALL`). */
export const DOPPEL_BUDGET_FIELDS: readonly DoppelBudgetField[] = [
  "planCeilingPercent",
  "dailyBudgetCents",
];

/** `value` is a limit `field` takes: a whole number within
 *  `DOPPEL_BUDGET_BOUNDS`, which the backend checks again. */
export function doppelBudgetFits(field: DoppelBudgetField, value: number): boolean {
  const { min, max } = DOPPEL_BUDGET_BOUNDS[field];
  return Number.isInteger(value) && value >= min && value <= max;
}

/** What the owner did on the setup screen. */
export interface DoppelSetupChoices {
  /** The starting point picked: it sets every stage before the choices
   *  below. */
  preset: DoppelPreset | null;
  /** Stages set here, after the starting point. */
  stages: Partial<Record<DoppelWorkStage, DoppelChoice<DoppelLevel>>>;
  /** Grants set here. */
  grants: DoppelGrantDraft;
  /** Limits set here; every project's settings only. */
  budget: Partial<DoppelBudget>;
  /** A first enable: confirming switches doppel on. */
  enable: boolean;
}

/** Where the setup starts in `context`: the suggested starting point on a
 *  first setup (which must set every stage), otherwise nothing changed. */
export const doppelStartingChoices = (
  context: DoppelSetupContext,
  enable = false,
): DoppelSetupChoices => ({
  preset: doppelFirstSetup(context) ? DOPPEL_SETUP_SUGGESTED : null,
  stages: {},
  grants: {},
  budget: {},
  enable,
});

/** The draft the owner's choices are, naming only what they chose: a limit
 *  only where it differs from the saved one, and only for every project. */
export function doppelSetupDraft(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
): DoppelSetupDraft {
  const global = doppelIsGlobal(context.scope);
  const draft: DoppelSetupDraft = { scope: context.scope };
  if (choices.preset) draft.preset = choices.preset;
  const stages = DOPPEL_WORK_STAGES.flatMap((stage) => {
    const to = choices.stages[stage];
    return to ? [{ stage, to }] : [];
  });
  if (stages.length > 0) draft.stages = stages;
  const grants: DoppelGrantDraft = {};
  for (const key of DOPPEL_GRANT_KEYS) {
    const choice = choices.grants[key];
    if (choice !== undefined) (grants as Record<string, unknown>)[key] = choice;
  }
  if (Object.keys(grants).length > 0) draft.grants = grants;
  if (global && choices.enable && !context.enabled) draft.enable = true;
  if (global) {
    for (const key of DOPPEL_BUDGET_FIELDS) {
      const value = choices.budget[key];
      if (value !== undefined && value !== context.budget[key]) draft[key] = value;
    }
  }
  return draft;
}

export function doppelPresetRaises(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
  key: DoppelGrantKey,
): boolean {
  return (
    choices.preset !== null &&
    choices.grants[key] === undefined &&
    context.presets[choices.preset].raises.some((f) => sameField(f, DOPPEL_GRANT_FIELD[key]))
  );
}

export function doppelPresetKeeps(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
  key: DoppelGrantKey,
): boolean {
  return (
    choices.preset !== null &&
    choices.grants[key] === undefined &&
    context.presets[choices.preset].kept.some((f) => sameField(f, DOPPEL_GRANT_FIELD[key]))
  );
}

/** What a field is chosen as with these choices: set to a value, or (a
 *  project's own only) following every project's. `null`: no level set. */
function chosen<T extends DoppelValue>(
  context: DoppelSetupContext,
  field: DoppelField,
  choice: DoppelChoice<T> | undefined,
): DoppelChoice<T> | null {
  if (choice !== undefined) return choice;
  const state = doppelFieldState(context, field);
  if (state?.own !== null && state?.own !== undefined) return { set: state.own as T };
  return doppelIsGlobal(context.scope) ? null : "inherit";
}

/** The level `stage` is chosen as. */
export function doppelStageChoice(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
  stage: DoppelWorkStage,
): DoppelChoice<DoppelLevel> | null {
  const own = choices.stages[stage];
  if (own === undefined && choices.preset)
    return { set: context.presets[choices.preset].levels[stage] };
  return chosen(context, { kind: "stage", stage }, own);
}

/** The level `stage` shows, at most what it takes: chosen, or followed from
 *  every project's. `null`: none is set. */
export function doppelStageLevel(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
  stage: DoppelWorkStage,
): DoppelLevel | null {
  const choice = doppelStageChoice(context, choices, stage);
  const level =
    choice === null
      ? null
      : choice === "inherit"
        ? (doppelFieldState(context, { kind: "stage", stage })?.every as DoppelLevel | null)
        : choice.set;
  return level ? doppelFitLevel(stage, level) : null;
}

/** Every stage's shown level, unset ones as Tell me. */
export function doppelShownLevels(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
): DoppelLifecycle {
  return Object.fromEntries(
    DOPPEL_WORK_STAGES.map((s) => [s, doppelStageLevel(context, choices, s) ?? "tell"]),
  ) as DoppelLifecycle;
}

/** What `key` is chosen as: chosen here, raised by the starting point, or as
 *  it is. */
export function doppelGrantChoice<K extends DoppelGrantKey>(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
  key: K,
): DoppelChoice<DoppelGrantValues[K]> {
  if (doppelPresetRaises(context, choices, key)) {
    return { set: "auto" as DoppelGrantValues[K] };
  }
  const choice = choices.grants[key] as unknown as DoppelChoice<DoppelGrantValues[K]> | undefined;
  return (
    chosen(context, DOPPEL_GRANT_FIELD[key], choice) ?? {
      set: doppelFieldState(context, DOPPEL_GRANT_FIELD[key])?.effective as DoppelGrantValues[K],
    }
  );
}

/** What `key` would hold with these choices (following every project's
 *  where it follows). */
export function doppelGrantValue<K extends DoppelGrantKey>(
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
  key: K,
): DoppelGrantValues[K] {
  const choice = doppelGrantChoice(context, choices, key);
  const state = doppelFieldState(context, DOPPEL_GRANT_FIELD[key]);
  return (choice === "inherit" ? state?.every : choice.set) as DoppelGrantValues[K];
}

/** Every grant with these choices. */
export const doppelGrantValues = (
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
): DoppelGrantValues =>
  Object.fromEntries(
    DOPPEL_GRANT_KEYS.map((k) => [k, doppelGrantValue(context, choices, k)]),
  ) as unknown as DoppelGrantValues;

/** Two choices of one field are the same. */
export const doppelSameChoice = <T>(
  a: DoppelChoice<T> | null,
  b: DoppelChoice<T> | null,
): boolean =>
  a === b || (a !== null && b !== null && a !== "inherit" && b !== "inherit" && a.set === b.set);

/** `key` is chosen otherwise than it is saved. */
export const doppelGrantChanged = (
  context: DoppelSetupContext,
  choices: DoppelSetupChoices,
  key: DoppelGrantKey,
): boolean =>
  !doppelSameChoice(
    doppelGrantChoice(context, choices, key),
    chosen(context, DOPPEL_GRANT_FIELD[key], undefined),
  );

const grantWord = (value: DoppelAutonomy) => (value === "off" ? "off" : "set to ask");

/** Sentences for a stage whose level the grants or the installed agents
 *  hold back, in the setup's voice; empty when the level does what it says.
 *  A hint while choosing: the review, made from everything in force, is
 *  what counts. */
export function doppelStageNotes(
  stage: DoppelWorkStage,
  level: DoppelLevel,
  grants: DoppelGrantValues,
  isolatedWorker: boolean,
): string[] {
  const at = doppelFitLevel(stage, level);
  if (at === "tell") return [];
  const notes: string[] = [];
  if (grants.research !== "auto") {
    notes.push(
      `I investigate only when you click: investigations on my own are ${grantWord(grants.research)} below.`,
    );
  }
  if (doppelStageCanBeHandled(stage)) {
    if (grants.fix !== "auto") {
      notes.push(
        doppelLevelAtLeast(at, "handle")
          ? `Fixes on my own are ${grantWord(grants.fix)} below, so I neither prepare nor push a fix here on my own.`
          : `Fixes on my own are ${grantWord(grants.fix)} below, so I prepare no fix here on my own.`,
      );
    } else if (!isolatedWorker) {
      notes.push(
        "No installed agent can run a fix that cannot push, so I start no fix here on my own until one is.",
      );
    }
  }
  if (stage === "maintain" && at === "merge" && grants.autoMergeDependabot === "off") {
    notes.push("Dependabot updates stay yours until you choose below which ones I may merge.");
  }
  return notes;
}

// ── The review ────────────────────────────────────────────────────────────

/** The review switches doppel on. */
export const doppelSwitchesOn = (changes: readonly DoppelFieldChange[]): boolean =>
  changes.some((c) => c.field.kind === "enabled" && c.after.own === true);

/** The grant changes of a review that give back what the owner took back:
 *  a grant switched off (or the web, refused) raised again. */
export const doppelRestores = (change: DoppelFieldChange): boolean =>
  change.direction === "raise" &&
  (((change.field.kind === "research" ||
    change.field.kind === "fix" ||
    change.field.kind === "observe") &&
    change.before.effective === "off") ||
    (change.field.kind === "research_web" && change.before.effective === false));

/** The effective level of a stage in `view`. */
export const doppelViewLevel = (
  view: DoppelEffectiveView,
  stage: DoppelWorkStage,
): DoppelLevel | null => view.stages.find((s) => s.stage === stage)?.level ?? null;

/** What a level says by itself: not a limit to explain beside it. */
const LEVEL_CODES: ReadonlySet<DoppelReasonCode> = new Set([
  "no_stages",
  "no_stage",
  "stage_tell",
  "stage_prepares_only",
  "stage_below_handle",
  "stage_never_merges",
  "stage_below_merge",
]);

/** What holds doppel back in a project beyond the levels: switches, grants,
 *  the repository's file, the installed agents. Each once, most
 *  restrictive first. */
export function doppelProjectLimits(view: DoppelEffectiveView): DoppelReason[] {
  const seen = new Map<string, DoppelReason>();
  const decisions: DoppelDecision[] = [...view.stages.flatMap((s) => s.decisions), ...view.actions];
  for (const d of decisions) {
    for (const r of d.reasons) {
      if (LEVEL_CODES.has(r.code)) continue;
      const key = `${r.code}:${r.by}`;
      if (!seen.has(key)) seen.set(key, r);
    }
  }
  const rank: Record<DoppelVerdict, number> = {
    unavailable: 0,
    owner: 1,
    deferred: 2,
    automatic: 3,
  };
  return [...seen.values()].sort((a, b) => rank[a.caps] - rank[b.caps]);
}

/** Where a project would do more on its own once an agent that can run a
 *  fix that cannot push is installed. */
export const doppelWaitsForWorker = (view: DoppelEffectiveView): boolean =>
  [...view.stages.flatMap((s) => s.decisions), ...view.actions].some(
    (d) => d.withWorker !== undefined && doppelOnItsOwn(d.withWorker) && !doppelOnItsOwn(d.verdict),
  );

/** It runs without the owner, now or once something that passes lets it. */
export const doppelOnItsOwn = (verdict: DoppelVerdict): boolean =>
  verdict === "automatic" || verdict === "deferred";

// ── Words ─────────────────────────────────────────────────────────────────

export const DOPPEL_LEVEL_NAME: Record<DoppelLevel, string> = {
  tell: "Tell me",
  prepare: "Get it ready",
  handle: "Handle it",
  merge: "Merge it",
};

export const DOPPEL_STAGE_NAME: Record<DoppelWorkStage, string> = {
  plan: "Plan",
  build: "Build",
  review: "Review",
  test: "Test",
  release: "Release",
  deploy: "Deploy",
  operate: "Operate",
  maintain: "Maintain",
};

export const DOPPEL_GRANT_LABEL: Record<DoppelGrantKey, string> = {
  research: "Start investigations with a stronger agent",
  fix: "Start fixes in an isolated worktree",
  observe: "Run the read-only health checks you approved",
  researchWeb: "Use the web in investigations I start",
  autoMergeDependabot: "Merge Dependabot updates",
};

export const DOPPEL_AUTONOMY_WORD: Record<DoppelAutonomy, string> = {
  auto: "On my own",
  ask: "When you click",
  off: "Never",
};

export const DOPPEL_MERGE_RANGE_WORD: Record<DoppelDependabotMerge, string> = {
  off: "None",
  patch: "Patch updates",
  minor: "Patch and minor updates",
};

/** How an action goes, in a table cell. */
export const DOPPEL_VERDICT_WORD: Record<DoppelVerdict, string> = {
  automatic: "on its own",
  deferred: "on its own, held now",
  owner: "asks you",
  unavailable: "not at all",
};

export const DOPPEL_ACTION_WORD: Record<DoppelAction, string> = {
  investigate: "Investigate",
  web_research: "Use the web",
  fix: "Fix",
  push: "Push",
  merge_fix: "Merge",
  merge_updates: "Merge Dependabot updates",
  probe: "Run approved health checks",
  read_logs: "Read approved logs",
};

/** The per-stage actions a review table shows, in order. */
export const DOPPEL_REVIEW_ACTIONS: readonly DoppelAction[] = [
  "investigate",
  "fix",
  "push",
  "merge_fix",
];

export const DOPPEL_SETUP_ROLE_WORD: Record<DoppelSetupRoleKind, string> = {
  triage: "Watching and the chat",
  investigate: "Investigations",
  fix: "Fixes I start",
};

/** Mirror of `SetBy::text`. */
export const DOPPEL_SET_BY_TEXT: Record<DoppelSetBy, string> = {
  global: "every project's setting",
  project: "this project's own setting",
  repo: "the repository's .raum.toml",
  legacy: "your settings from before the setup",
  rule: "always",
  item: "this item",
  ledger: "your answer in this project",
  live: "right now",
};

/** Mirror of `Code::text`. */
export const DOPPEL_REASON_TEXT: Record<DoppelReasonCode, string> = {
  doppel_off: "doppel is off",
  project_off: "doppel is off for this project",
  unknown_project: "the project is gone",
  unreadable: "a settings file could not be read",
  paused: "doppel is paused here",
  no_stages: "the setup has not set this stage",
  no_stage: "it belongs to no stage of the work",
  research_off: "investigations are switched off",
  research_ask: "investigations wait for a click",
  web_off: "its own investigations stay off the web",
  fix_off: "fixes are switched off",
  fix_ask: "fixes wait for a click",
  observe_off: "health checks are switched off",
  stage_tell: "the stage is set to Tell me",
  stage_prepares_only: "doppel at most prepares this stage",
  stage_below_handle: "the stage is not set to Handle it",
  stage_never_merges: "doppel never merges in this stage",
  stage_below_merge: "the stage is not set to Merge it",
  update_range_off: "no update range is allowed",
  watch_muted: "that watch is switched off",
  no_isolated_worker: "no installed agent can run a fix that cannot push",
  outside_text: "it came from text written outside the project",
  web_informed: "its investigation could read web pages",
  declined: "you said no to it",
  not_now: "you said not now",
  taken_over: "you took it over",
  asks_first: "it changes something that always asks",
  pushed_on_approval: "it was pushed on your Allow",
  push_unknown: "nothing shows raum pushed it on its own",
  budget_spent: "today's budget is spent",
  plan_nearly_used: "your plan is nearly used up",
  daily_cap: "today's limit is reached",
  branch_red: "something is failing on the default branch or in a deploy",
  check_unapproved: "you have not allowed it yet",
  check_denied: "you said no to it",
  check_paused: "it reads log lines, so it no longer runs",
  check_missing: "it is no longer there",
  withheld: "the settings hold it back",
};

/** Mirror of `Reason::text`: "fixes wait for a click (this project's own
 *  setting)". */
export function doppelReasonText(reason: DoppelReason): string {
  const text = DOPPEL_REASON_TEXT[reason.code] ?? reason.code;
  return reason.by === "rule" || reason.by === "item" || reason.by === "live"
    ? text
    : `${text} (${DOPPEL_SET_BY_TEXT[reason.by] ?? reason.by})`;
}

/** What a field is called. */
export function doppelFieldLabel(field: DoppelField): string {
  switch (field.kind) {
    case "enabled":
      return "doppel";
    case "stage":
      return DOPPEL_STAGE_NAME[field.stage];
    case "research":
      return DOPPEL_GRANT_LABEL.research;
    case "research_web":
      return DOPPEL_GRANT_LABEL.researchWeb;
    case "fix":
      return DOPPEL_GRANT_LABEL.fix;
    case "observe":
      return DOPPEL_GRANT_LABEL.observe;
    case "auto_merge_dependabot":
      return DOPPEL_GRANT_LABEL.autoMergeDependabot;
  }
}

/** A field's value in words; `null` as `unset` says. */
export function doppelValueWords(
  field: DoppelField,
  value: DoppelValue | null,
  unset = "not set",
): string {
  if (value === null) return unset;
  switch (field.kind) {
    case "enabled":
      return value ? "on" : "off";
    case "stage":
      return DOPPEL_LEVEL_NAME[value as DoppelLevel] ?? String(value);
    case "research_web":
      return value ? "allowed" : "not allowed";
    case "auto_merge_dependabot":
      return DOPPEL_MERGE_RANGE_WORD[value as DoppelDependabotMerge] ?? String(value);
    default:
      return DOPPEL_AUTONOMY_WORD[value as DoppelAutonomy] ?? String(value);
  }
}

/** One change of a review in `scope`, in words: what is in force before and
 *  after, and for a project's own where it is set when only that changes. */
export function doppelChangeWords(change: DoppelFieldChange, scope: DoppelScope): string {
  const label = doppelFieldLabel(change.field);
  const before = doppelValueWords(change.field, change.before.effective);
  const after = doppelValueWords(change.field, change.after.effective);
  const follows = !doppelIsGlobal(scope) && change.after.own === null;
  if (before !== after) {
    return follows
      ? `${label}: ${before} → ${after}, like every project`
      : `${label}: ${before} → ${after}`;
  }
  // What is in force stays; where it is set changes.
  if (doppelIsGlobal(scope)) return `${label}: stays ${after}`;
  return follows
    ? `${label}: stays ${after}, now like every project`
    : `${label}: stays ${after}, now set for this project`;
}

const DOPPEL_FILE_WORD: Partial<Record<DoppelSetBy, string>> = {
  global: "config.toml",
  project: "The project's project.toml",
  repo: "The repository's .raum.toml",
  ledger: "doppel's record of this project",
};

/** Why the setup could not read, review or save, in words. */
export function doppelSetupErrorWords(error: unknown): string {
  if (isDoppelSetupError(error)) {
    switch (error.kind) {
      case "unknown_project":
        return "That project is gone.";
      case "unreadable":
        return `${DOPPEL_FILE_WORD[error.file] ?? "A settings file"} could not be read, so nothing was changed. Fix the file and try again.`;
      case "budget_is_global":
        return "The budget is shared by every project: set it for all projects, not for one.";
      case "out_of_bounds":
        return error.field === "dailyBudgetCents"
          ? `The spending limit must be between ${doppelUsd(error.min / 100)} and ${doppelUsd(error.max / 100)}, in whole cents.`
          : `The plan threshold must be a whole percent between ${error.min} and ${error.max}.`;
      case "enable_is_global":
        return "doppel is switched on for every project, not for one.";
      case "inherit_is_project_only":
        return "Only a project's own setting can follow every project's.";
      case "incomplete_setup":
        return "A first setup sets every stage. Pick a starting point.";
      case "stale":
        return "Your settings changed since this review. Nothing was saved.";
      case "not_saved":
        return `doppel could not save that: ${error.message}`;
    }
  }
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  return "Something went wrong; see the raum log.";
}

// ── Cost ──────────────────────────────────────────────────────────────────

/** How the harness doppel runs on is paid for, which decides what a budget
 *  is counted in. `unknown`: raum could not tell, so both limits apply. */
export type DoppelBilling = "plan" | "api" | "unknown";

/** From the usage report's billing of `kind`. */
export function doppelBilling(
  kind: AgentKind | null,
  info: BillingInfo | undefined,
): DoppelBilling {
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

/** "$3.10". */
export const doppelUsd = (usd: number): string => `$${usd.toFixed(2)}`;

/** A rolling 24-hour limit in cents: zero is no limit. */
export const doppelDailyLimitWords = (cents: number): string =>
  cents === 0 ? "Unlimited" : `${doppelUsd(cents / 100)} in any 24 hours, all projects`;

/** A plan threshold: zero is none. */
export const doppelPlanLimitWords = (percent: number): string =>
  percent === 0
    ? "No plan threshold: my background work never waits for your plan"
    : `My background work waits once your plan window is ${percent}% used`;

export const DOPPEL_BUDGET_LABEL: Record<DoppelBudgetField, string> = {
  planCeilingPercent: "Plan threshold",
  dailyBudgetCents: "Spending limit, rolling 24 hours",
};

/** A limit, short: zero is none. */
export const doppelBudgetWords = (field: DoppelBudgetField, value: number): string =>
  field === "planCeilingPercent"
    ? value === 0
      ? "none"
      : `${value}%`
    : value === 0
      ? "no limit"
      : doppelUsd(value / 100);

/** One limit a review or a save changes: "Plan threshold: 85% → 70%". */
export const doppelBudgetChangeWords = (change: DoppelBudgetChange): string =>
  `${DOPPEL_BUDGET_LABEL[change.field]}: ${doppelBudgetWords(change.field, change.from)} → ${doppelBudgetWords(change.field, change.to)}`;

/** What the last days cost, with what is estimated or unknown said so. */
export function doppelRecentCostWords(week: DoppelWeek | null): string {
  if (!week) return "Recent cost unknown: it could not be read.";
  if (week.days === 0) return "Nothing spent yet: I have not run.";
  const span = week.days >= 7 ? "Last 7 days" : week.days <= 1 ? "Today" : `Last ${week.days} days`;
  const usd = week.costMicros / 1e6;
  const estimated = week.estimatedMicros / 1e6;
  const unpriced = week.unpricedRuns;
  if (usd === 0 && unpriced === 0) return `${span}: nothing spent.`;
  if (usd === 0) return `${span}: cost unknown, no run could be priced.`;
  const notes = [
    estimated > 0 ? `about ${doppelUsd(estimated)} of it estimated` : null,
    unpriced > 0 ? `${unpriced} ${unpriced === 1 ? "run" : "runs"} at an unknown price` : null,
  ].filter((n): n is string => n !== null);
  return notes.length > 0
    ? `${span}: ${doppelUsd(usd)} (${notes.join(", ")}).`
    : `${span}: ${doppelUsd(usd)}.`;
}
