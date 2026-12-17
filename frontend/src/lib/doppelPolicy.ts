/**
 * What doppel may do on its own, decided in one place: the IPC shapes of
 * `raum_core::doppel::policy` and `src-tauri/src/commands/doppel/policy.rs`.
 *
 * - `previewDoppelSetup` reviews a draft of the setup for one scope (every
 *   project, or one project's own exceptions): the typed diff, what it means
 *   in each project, and the revision a save must present.
 * - `applyDoppelSetup` saves exactly that draft, if nothing the review showed
 *   changed since; otherwise it rejects with `{ kind: "stale" }` and writes
 *   nothing. Saving an unchanged review writes nothing.
 * - The budget (`planCeilingPercent`, `dailyBudgetCents`) is every project's:
 *   a draft of every project's settings may set it, whole numbers within
 *   `DOPPEL_BUDGET_BOUNDS`, and its review lists it apart from the settings
 *   (`DoppelSetupPreview.budget`). The view shows the limits saved now.
 *
 * Field names are camelCase; enum values are snake_case, as serde writes them.
 * A rejected call rejects with a `DoppelSetupError`.
 */
import { invoke } from "@tauri-apps/api/core";

import type { DoppelAutonomy, DoppelDependabotMerge, DoppelLevel, DoppelWorkStage } from "./doppel";

// ---- what is decided ----------------------------------------------------------

/** Something doppel does on its own. */
export type DoppelAction =
  | "investigate"
  | "web_research"
  | "fix"
  | "push"
  | "merge_fix"
  | "merge_updates"
  | "probe"
  | "read_logs";

/** Decided per stage of the work, in this order (`DoppelStageView.decisions`). */
export const DOPPEL_STAGE_ACTIONS: readonly DoppelAction[] = [
  "investigate",
  "web_research",
  "fix",
  "push",
  "merge_fix",
];

/** Decided once per project, in this order (`DoppelEffectiveView.actions`). */
export const DOPPEL_PROJECT_ACTIONS: readonly DoppelAction[] = [
  "merge_updates",
  "probe",
  "read_logs",
];

/**
 * How an action goes, from least to most: not doppel's to do at all, waits for
 * the owner, would run on its own but something holds it now (the budget, the
 * plan, a pause, a file that does not read), runs on its own.
 */
export type DoppelVerdict = "unavailable" | "owner" | "deferred" | "automatic";

/** Where what holds an action comes from. */
export type DoppelSetBy =
  /** `[doppel]` in config.toml: every project. */
  | "global"
  /** The project's own `[doppel]` in project.toml. */
  | "project"
  /** The repository's committed `.raum.toml` (only ever lowers). */
  | "repo"
  /** The levels the older switches amount to, where the setup never set one. */
  | "legacy"
  /** A rule of doppel's, the same for everyone. */
  | "rule"
  /** The card or fix it is about. */
  | "item"
  /** The project's own state in doppel: its switch, the checks the owner answered. */
  | "ledger"
  /** How things stand now: budget, plan, installed agents, today's count. */
  | "live";

/** Why an action does not simply run. Stable names. */
export type DoppelReasonCode =
  | "doppel_off"
  | "project_off"
  | "unknown_project"
  | "unreadable"
  | "paused"
  | "no_stages"
  | "no_stage"
  | "research_off"
  | "research_ask"
  | "web_off"
  | "fix_off"
  | "fix_ask"
  | "observe_off"
  | "stage_tell"
  | "stage_prepares_only"
  | "stage_below_handle"
  | "stage_never_merges"
  | "stage_below_merge"
  | "update_range_off"
  | "watch_muted"
  | "no_isolated_worker"
  | "outside_text"
  | "web_informed"
  | "declined"
  | "not_now"
  | "taken_over"
  | "asks_first"
  | "pushed_on_approval"
  | "push_unknown"
  | "budget_spent"
  | "plan_nearly_used"
  | "daily_cap"
  | "branch_red"
  | "check_unapproved"
  | "check_denied"
  | "check_paused"
  | "check_missing"
  | "withheld";

/** One thing that holds an action, where it is set and how far it holds it. */
export interface DoppelReason {
  code: DoppelReasonCode;
  by: DoppelSetBy;
  stage?: DoppelWorkStage;
  /** The most this reason lets the action be. */
  caps: DoppelVerdict;
}

/** What doppel may do about one action, and why. */
export interface DoppelDecision {
  action: DoppelAction;
  verdict: DoppelVerdict;
  /** Most restrictive first; empty when it runs on its own. */
  reasons: DoppelReason[];
  /** What it would be with an agent installed that can run a fix that cannot push. */
  withWorker?: DoppelVerdict;
}

// ---- the effective view --------------------------------------------------------

export interface DoppelSetting<T> {
  value: T;
  setBy: DoppelSetBy;
}

/** The independent grants in force: a stage edit never changes them. */
export interface DoppelGrants {
  research: DoppelSetting<DoppelAutonomy>;
  researchWeb: DoppelSetting<boolean>;
  fix: DoppelSetting<DoppelAutonomy>;
  observe: DoppelSetting<DoppelAutonomy>;
  autoMergeDependabot: DoppelSetting<DoppelDependabotMerge>;
}

export interface DoppelStageView {
  stage: DoppelWorkStage;
  /** The level in force, at most `most`; `null` before the setup set one. */
  level: DoppelLevel | null;
  setBy: DoppelSetBy | null;
  /** The highest level the stage takes. */
  most: DoppelLevel;
  /** `DOPPEL_STAGE_ACTIONS`, in order. */
  decisions: DoppelDecision[];
}

/** What doppel does on its own in one project, stage by stage, and why. */
export interface DoppelEffectiveView {
  enabled: boolean;
  paused: boolean;
  /** Some installed agent can run a fix that cannot push. */
  isolatedWorker: boolean;
  /** The setup set levels (here or for every project). */
  setUp: boolean;
  grants: DoppelGrants;
  stages: DoppelStageView[];
  /** `DOPPEL_PROJECT_ACTIONS`, in order, for what the owner already allowed. */
  actions: DoppelDecision[];
  /**
   * The limits every project shares, as saved. Always sent; optional only so
   * stand-ins written before the budget still type.
   */
  budget?: DoppelBudget;
}

// ---- the budget ----------------------------------------------------------------------

/** What doppel's own work may spend, every project's at once. */
export interface DoppelBudget {
  /** Above this share of the plan window doppel's own background work waits. 0 = no threshold. */
  planCeilingPercent: number;
  /** Rolling 24 hours across every project, in US cents. 0 = no limit. */
  dailyBudgetCents: number;
}

export type DoppelBudgetField = keyof DoppelBudget;

/** The whole numbers a limit takes, both ends included; 0 is no limit. */
export interface DoppelBudgetBounds {
  min: number;
  max: number;
}

/** A draft outside them is refused with `out_of_bounds`. */
export const DOPPEL_BUDGET_BOUNDS: Readonly<Record<DoppelBudgetField, DoppelBudgetBounds>> = {
  planCeilingPercent: { min: 0, max: 100 },
  dailyBudgetCents: { min: 0, max: 4_294_967_295 },
};

// ---- reviewed edits ----------------------------------------------------------------

/** Where one save goes. Never both. */
export type DoppelScope = { kind: "global" } | { kind: "project"; slug: string };

/** A starting point of the setup. No preset merges anything. */
export type DoppelPreset = "tell_me" | "get_it_ready" | "handle_it";

/** What a draft wants of one setting: a value, or (a project's own only) to follow every project's again. */
export type DoppelChoice<T> = { set: T } | "inherit";

export interface DoppelStageChoice {
  stage: DoppelWorkStage;
  to: DoppelChoice<DoppelLevel>;
}

/** The grants a draft changes on purpose; absent ones stay as they are. */
export interface DoppelGrantDraft {
  research?: DoppelChoice<DoppelAutonomy>;
  researchWeb?: DoppelChoice<boolean>;
  fix?: DoppelChoice<DoppelAutonomy>;
  observe?: DoppelChoice<DoppelAutonomy>;
  autoMergeDependabot?: DoppelChoice<DoppelDependabotMerge>;
}

/**
 * What the owner reviews: a preset, stages and grants for one scope, applied
 * in that order. A preset raises a grant only on a first setup and only from
 * its default; a revoked grant comes back only when named in `grants`.
 */
export interface DoppelSetupDraft {
  scope: DoppelScope;
  preset?: DoppelPreset | null;
  stages?: DoppelStageChoice[];
  grants?: DoppelGrantDraft;
  /** doppel's switch, every project only: a first enable stays a draft until saved. */
  enable?: boolean | null;
  /** The plan threshold to save, every project only; absent or `null` leaves it as it is. */
  planCeilingPercent?: number | null;
  /** The daily spending limit to save, in US cents, every project only; absent or `null` leaves it as it is. */
  dailyBudgetCents?: number | null;
}

/** One setting a save can change. */
export type DoppelField =
  | { kind: "enabled" }
  | { kind: "stage"; stage: DoppelWorkStage }
  | { kind: "research" }
  | { kind: "research_web" }
  | { kind: "fix" }
  | { kind: "observe" }
  | { kind: "auto_merge_dependabot" };

/** A setting's value, by its field. */
export type DoppelValue = boolean | DoppelLevel | DoppelAutonomy | DoppelDependabotMerge;

export interface DoppelSlot {
  /** What the saved scope's own file says; `null`: follows every project's (or unset). */
  own: DoppelValue | null;
  /** What is in force there. */
  effective: DoppelValue | null;
}

/** `same`: what is in force stays, where it is set changes. */
export type DoppelDirection = "raise" | "lower" | "same";

export interface DoppelFieldChange {
  field: DoppelField;
  before: DoppelSlot;
  after: DoppelSlot;
  direction: DoppelDirection;
}

/** One decision a save changes. `stage` is absent for a project action. */
export interface DoppelActionChange {
  stage?: DoppelWorkStage;
  action: DoppelAction;
  before: DoppelVerdict;
  after: DoppelVerdict;
  withWorker?: DoppelVerdict;
  /** Why it stands as it does after the save. */
  reasons: DoppelReason[];
}

/** One limit a save changes. `raise`: doppel may spend more (0, no limit, is the most). */
export interface DoppelBudgetChange {
  field: DoppelBudgetField;
  from: number;
  to: number;
  direction: DoppelDirection;
}

/** What a save means for one project. */
export interface DoppelProjectEffect {
  slug: string;
  name: string;
  /** Everything as it would stand after the save. */
  view: DoppelEffectiveView;
  changed: DoppelActionChange[];
  /** Where it would newly push or merge on its own (now, or once such an agent is installed). */
  widened: DoppelActionChange[];
}

export interface DoppelSetupPreview {
  scope: DoppelScope;
  /** Present it to `applyDoppelSetup` unchanged. */
  revision: string;
  changes: DoppelFieldChange[];
  /**
   * The limits the save changes (every project's settings only), plan threshold
   * first. Always sent; optional only so stand-ins written before the budget
   * still type.
   */
  budget?: DoppelBudgetChange[];
  /** Nothing would change, neither `changes` nor `budget`: saving is a no-op. */
  unchanged: boolean;
  /** Grants the preset assumes that stay as they are: restoring one is its own choice. */
  kept: DoppelField[];
  projects: DoppelProjectEffect[];
}

/** What a save did. */
export interface DoppelSetupReceipt {
  scope: DoppelScope;
  changes: DoppelFieldChange[];
  /** The limits saved. Always sent; optional for receipts made without a save. */
  budget?: DoppelBudgetChange[];
  /** Nothing was written. */
  unchanged: boolean;
}

/** Why a review or a save could not go ahead. */
export type DoppelSetupError =
  | { kind: "unknown_project" }
  /** A settings file this scope reads does not parse, or has a key that does not. */
  | { kind: "unreadable"; file: DoppelSetBy }
  | { kind: "enable_is_global" }
  | { kind: "inherit_is_project_only" }
  /** A first setup sets every stage (a preset does). */
  | { kind: "incomplete_setup" }
  /** The budget is every project's: a project's own exceptions do not set it. */
  | { kind: "budget_is_global" }
  /** A limit that is not a whole number in `min..=max`. */
  | { kind: "out_of_bounds"; field: DoppelBudgetField; min: number; max: number }
  /** Something changed since the review: review again. */
  | { kind: "stale" }
  | { kind: "not_saved"; message: string };

const SETUP_ERROR_KINDS: ReadonlySet<string> = new Set([
  "unknown_project",
  "unreadable",
  "enable_is_global",
  "inherit_is_project_only",
  "incomplete_setup",
  "budget_is_global",
  "out_of_bounds",
  "stale",
  "not_saved",
]);

/** Whether a rejection of the calls below is a `DoppelSetupError`. */
export function isDoppelSetupError(error: unknown): error is DoppelSetupError {
  if (typeof error !== "object" || error === null || !("kind" in error)) return false;
  const kind = (error as { kind: unknown }).kind;
  return typeof kind === "string" && SETUP_ERROR_KINDS.has(kind);
}

// ---- IPC ------------------------------------------------------------------------------

/** Review `draft`; writes nothing. */
export const previewDoppelSetup = (draft: DoppelSetupDraft) =>
  invoke<DoppelSetupPreview>("doppel_setup_preview", { draft });

/** Save `draft` as reviewed under `revision`. */
export const applyDoppelSetup = (draft: DoppelSetupDraft, revision: string) =>
  invoke<DoppelSetupReceipt>("doppel_setup_apply", { draft, revision });
