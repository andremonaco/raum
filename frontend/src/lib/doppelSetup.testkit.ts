/**
 * Fixtures for doppel's setup: what a scope starts from
 * (`doppel_setup_context`), what doppel does in a project
 * (`DoppelEffectiveView`), and a stand-in for the backend's review of a
 * draft (`doppelFakePreview`) that follows `policy::targets` and
 * `policy::preview` closely enough for the screen's tests. Tests set what
 * they are about; the backend's own rules are tested in Rust.
 */

import {
  DOPPEL_WORK_STAGES,
  type DoppelLevel,
  type DoppelLifecycle,
  type DoppelWorkStage,
} from "./doppel";
import {
  DOPPEL_BUDGET_BOUNDS,
  DOPPEL_PROJECT_ACTIONS,
  DOPPEL_STAGE_ACTIONS,
  type DoppelAction,
  type DoppelBudget,
  type DoppelBudgetChange,
  type DoppelDecision,
  type DoppelDirection,
  type DoppelEffectiveView,
  type DoppelField,
  type DoppelFieldChange,
  type DoppelProjectEffect,
  type DoppelPreset,
  type DoppelReason,
  type DoppelSetupDraft,
  type DoppelSetupPreview,
  type DoppelValue,
  type DoppelVerdict,
} from "./doppelPolicy";
import {
  DOPPEL_BUDGET_FIELDS,
  DOPPEL_GRANT_FIELD,
  DOPPEL_GRANT_KEYS,
  type DoppelFieldState,
  type DoppelGrantValues,
  type DoppelSetupContext,
  type DoppelSetupRole,
  doppelFieldState,
  doppelFitLevel,
} from "./doppelSetup";

export const ALL_TELL: DoppelLifecycle = {
  plan: "tell",
  build: "tell",
  review: "tell",
  test: "tell",
  release: "tell",
  deploy: "tell",
  operate: "tell",
  maintain: "tell",
};

export function doppelPresetLevels(preset: DoppelPreset): DoppelLifecycle {
  if (preset === "tell_me") return ALL_TELL;
  const level = preset === "handle_it" ? "handle" : "prepare";
  return {
    plan: "prepare",
    review: "prepare",
    deploy: "tell",
    build: level,
    test: level,
    release: level,
    operate: level,
    maintain: level,
  };
}

/** raum's defaults for the grants. */
export const DEFAULT_GRANTS: DoppelGrantValues = {
  research: "ask",
  researchWeb: true,
  fix: "ask",
  observe: "ask",
  autoMergeDependabot: "off",
};

/** Triage and investigations on Claude Code, fixes on Codex: Claude Code
 *  cannot run a fix that cannot push. */
export const ROLES: DoppelSetupRole[] = [
  { role: "triage", harness: "claude-code", model: "claude-haiku-5-5", fallback: false },
  { role: "investigate", harness: "claude-code", model: null, fallback: false },
  { role: "fix", harness: "codex", model: null, fallback: true },
];

export interface ContextFixture {
  /** A project's own exceptions; absent: every project's settings. */
  project?: string;
  enabled?: boolean;
  /** Every project's levels; `null` (default): the setup never ran. */
  levels?: DoppelLifecycle | null;
  /** Every project's grants. */
  grants?: Partial<DoppelGrantValues>;
  /** The project's own levels. */
  ownLevels?: Partial<DoppelLifecycle>;
  /** The project's own grants. */
  ownGrants?: Partial<DoppelGrantValues>;
  budget?: Partial<DoppelBudget>;
  isolatedWorker?: boolean;
  roles?: DoppelSetupRole[];
  planUsedPercent?: number | null;
}

/** What a scope starts from: by default a new owner, doppel off, the setup
 *  never ran, raum's defaults everywhere. */
export function doppelSetupContextFixture(o: ContextFixture = {}): DoppelSetupContext {
  const project = o.project !== undefined;
  const levels = o.levels ?? null;
  const grants = { ...DEFAULT_GRANTS, ...o.grants };
  const state = (
    field: DoppelField,
    every: DoppelValue | null,
    own: DoppelValue | null | undefined,
    fit: (v: DoppelValue) => DoppelValue = (v) => v,
  ): DoppelFieldState => {
    const mine = project ? (own ?? null) : every;
    const effective = mine ?? every;
    return {
      field,
      own: mine,
      effective: effective === null ? null : fit(effective),
      every: every === null ? null : fit(every),
      setBy: effective === null ? null : project && own != null ? "project" : "global",
    };
  };
  const plan = (id: DoppelPreset) => {
    const raises: DoppelField[] = [],
      kept: DoppelField[] = [];
    if (id !== "tell_me")
      for (const kind of ["research", "fix"] as const) {
        const current = (project && o.ownGrants?.[kind]) || grants[kind];
        if (!project && !levels && current === "ask") raises.push({ kind });
        else if (current !== "auto") kept.push({ kind });
      }
    return { levels: doppelPresetLevels(id), raises, kept };
  };
  return {
    presets: {
      tell_me: plan("tell_me"),
      get_it_ready: plan("get_it_ready"),
      handle_it: plan("handle_it"),
    },
    scope: project ? { kind: "project", slug: o.project! } : { kind: "global" },
    enabled: o.enabled ?? false,
    setUp: levels !== null,
    fields: [
      state({ kind: "enabled" }, o.enabled ?? false, undefined),
      ...DOPPEL_WORK_STAGES.map((stage) =>
        state({ kind: "stage", stage }, levels?.[stage] ?? null, o.ownLevels?.[stage], (v) =>
          doppelFitLevel(stage, v as DoppelLevel),
        ),
      ),
      ...DOPPEL_GRANT_KEYS.map((key) =>
        state(DOPPEL_GRANT_FIELD[key], grants[key], o.ownGrants?.[key]),
      ),
    ],
    budget: { planCeilingPercent: 85, dailyBudgetCents: 0, ...o.budget },
    isolatedWorker: o.isolatedWorker ?? true,
    roles: o.roles ?? ROLES,
    planUsedPercent: o.planUsedPercent ?? null,
  };
}

/** What doppel does in a project at `levels`: each decision `verdict(…)`,
 *  with `reasons(…)` where it does not run on its own. */
export function doppelEffectiveViewFixture(
  levels: DoppelLifecycle | null,
  verdict: (stage: DoppelWorkStage | null, action: DoppelAction) => DoppelVerdict = () => "owner",
  reasons: (stage: DoppelWorkStage | null, action: DoppelAction) => DoppelReason[] = () => [],
  over: Partial<DoppelEffectiveView> = {},
): DoppelEffectiveView {
  const decide = (stage: DoppelWorkStage | null, action: DoppelAction): DoppelDecision => {
    const v = verdict(stage, action);
    return { action, verdict: v, reasons: v === "automatic" ? [] : reasons(stage, action) };
  };
  return {
    enabled: true,
    paused: false,
    isolatedWorker: true,
    setUp: levels !== null,
    grants: {
      research: { value: "ask", setBy: "global" },
      researchWeb: { value: true, setBy: "global" },
      fix: { value: "ask", setBy: "global" },
      observe: { value: "ask", setBy: "global" },
      autoMergeDependabot: { value: "off", setBy: "global" },
    },
    budget: { planCeilingPercent: 85, dailyBudgetCents: 0 },
    stages: DOPPEL_WORK_STAGES.map((stage) => ({
      stage,
      level: levels ? doppelFitLevel(stage, levels[stage]) : null,
      setBy: levels ? "global" : null,
      most: doppelFitLevel(stage, "merge"),
      decisions: DOPPEL_STAGE_ACTIONS.map((a) => decide(stage, a)),
    })),
    actions: DOPPEL_PROJECT_ACTIONS.map((a) => decide(null, a)),
    ...over,
  };
}

/** What a save means for project "raum", by default nothing. */
export const doppelProjectEffectFixture = (
  over: Partial<DoppelProjectEffect> = {},
): DoppelProjectEffect => ({
  slug: "raum",
  name: "raum",
  view: doppelEffectiveViewFixture(doppelPresetLevels("get_it_ready")),
  changed: [],
  widened: [],
  ...over,
});

const RANK: Record<string, number> = {
  tell: 0,
  prepare: 1,
  handle: 2,
  merge: 3,
  off: 0,
  ask: 1,
  auto: 2,
  patch: 1,
  minor: 2,
};
const rank = (v: DoppelValue | null): number =>
  v === null ? 0 : typeof v === "boolean" ? Number(v) : (RANK[v] ?? 0);

/** `limit_direction`: 0 is no limit, above every other. */
const limitDirection = (from: number, to: number): DoppelDirection => {
  const r = (v: number) => (v === 0 ? Number.POSITIVE_INFINITY : v);
  return r(to) > r(from) ? "raise" : r(to) < r(from) ? "lower" : "same";
};

/** The limits `draft` sets that differ from `context`'s, as
 *  `policy::budget_changes` checks and lists them. Throws its errors. */
function budgetChanges(context: DoppelSetupContext, draft: DoppelSetupDraft): DoppelBudgetChange[] {
  const drafted = DOPPEL_BUDGET_FIELDS.filter((f) => draft[f] != null);
  if (drafted.length === 0) return [];
  if (context.scope.kind !== "global") throw { kind: "budget_is_global" };
  return drafted.flatMap((field) => {
    const to = draft[field]!;
    const { min, max } = DOPPEL_BUDGET_BOUNDS[field];
    if (!Number.isInteger(to) || to < min || to > max) {
      throw { kind: "out_of_bounds", field, min, max };
    }
    const from = context.budget[field];
    return from === to ? [] : [{ field, from, to, direction: limitDirection(from, to) }];
  });
}

/** The review of `draft` against `context`, as the backend makes it: the
 *  starting point first (raising investigations and fixes only on a first
 *  setup and only from "ask", else keeping them), then the stages, the
 *  grants and the switch; only what differs from the scope's own file is a
 *  change. The limits are listed apart. `over` sets the rest (projects,
 *  revision). Throws a `DoppelSetupError` where the backend refuses the
 *  budget. */
export function doppelFakePreview(
  context: DoppelSetupContext,
  draft: DoppelSetupDraft,
  over: Partial<DoppelSetupPreview> = {},
): DoppelSetupPreview {
  const budget = budgetChanges(context, draft);
  const targets: [DoppelField, DoppelValue | null][] = [];
  const key = (f: DoppelField) => (f.kind === "stage" ? `stage:${f.stage}` : f.kind);
  const set = (field: DoppelField, value: DoppelValue | null) => {
    const at = targets.findIndex(([f]) => key(f) === key(field));
    if (at >= 0) targets.splice(at, 1);
    targets.push([field, value]);
  };
  const kept: DoppelField[] = [];
  if (draft.preset) {
    const plan = context.presets[draft.preset];
    for (const stage of DOPPEL_WORK_STAGES) set({ kind: "stage", stage }, plan.levels[stage]);
    for (const field of plan.raises) set(field, "auto");
    kept.push(...plan.kept);
  }
  for (const s of draft.stages ?? []) {
    set({ kind: "stage", stage: s.stage }, s.to === "inherit" ? null : s.to.set);
  }
  for (const k of DOPPEL_GRANT_KEYS) {
    const choice = draft.grants?.[k];
    if (choice === undefined) continue;
    const field = DOPPEL_GRANT_FIELD[k];
    set(field, choice === "inherit" ? null : choice.set);
    const at = kept.findIndex((f) => f.kind === field.kind);
    if (at >= 0) kept.splice(at, 1);
  }
  if (draft.enable != null) set({ kind: "enabled" }, draft.enable);
  const changes = targets.flatMap(([field, value]): DoppelFieldChange[] => {
    const state = doppelFieldState(context, field);
    if ((state?.own ?? null) === value) return [];
    const fit = (v: DoppelValue | null) =>
      v !== null && field.kind === "stage" ? doppelFitLevel(field.stage, v as DoppelLevel) : v;
    const before = { own: state?.own ?? null, effective: state?.effective ?? null };
    const after = { own: value, effective: fit(value ?? state?.every ?? null) };
    const direction =
      rank(after.effective) > rank(before.effective)
        ? "raise"
        : rank(after.effective) < rank(before.effective)
          ? "lower"
          : "same";
    return [{ field, before, after, direction }];
  });
  return {
    scope: context.scope,
    revision: "rev-1",
    changes,
    budget,
    unchanged: changes.length === 0 && budget.length === 0,
    kept,
    projects: [],
    ...over,
  };
}
