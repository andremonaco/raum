/**
 * doppel — frontend mirror of the developer's "second self": the per-project
 * background agent kept by `src-tauri/src/commands/doppel`.
 *
 * One `DoppelView` per project (ledger items, the conversation, standing
 * instructions, run budget), fetched with `doppel_get` and re-fetched on
 * every `doppel-changed` event. Nothing is patched optimistically: the
 * ledger on disk is the single authority and a round trip is a local read.
 *
 * Starting an item goes through the same `raum:spawn-requested` event every
 * other pane uses, so the session is an ordinary, visible harness pane. The
 * launch prompt carries a `doppel:<id>` marker; the backend reads it off the
 * harness's first prompt and binds the item to that exact session, so the
 * card ticks itself when the session ends. A fix is dispatched by the backend
 * (`doppel_fix`: worktree, background session, claim) whether the user
 * clicked it or doppel started it on its own.
 *
 * doppel's face is the x² in the top row (`components/doppel.tsx`); the
 * shared state it shows lives here: whether its popover is open and on what,
 * the last "while you were away" briefing, and the reactions it plays.
 */

import { projectReader } from "./doppelReader";
import { createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { type AgentKind, kindDisplayLabel } from "./agentKind";
import type { DoppelMood, DoppelReaction } from "./doppelRig";
import {
  adoptOrphanSession,
  isPaneMinimized,
  restorePane,
  runtimeLayoutStore,
  setFocusedPaneId,
} from "../stores/runtimeLayoutStore";
import { terminalStore } from "../stores/terminalStore";
import { closeDoppelInbox, showDoppelProject } from "./doppelSpace";
import { activateView } from "./viewActivation";

export type DoppelItemKind = "loose_end" | "gap" | "risk" | "next";
export type DoppelItemStatus =
  | "open"
  | "claimed"
  | "landed"
  | "done"
  | "dismissed"
  | "snoozed"
  | "retired"
  | "ignored";
export type DoppelDismissReason = "not_wanted" | "already_done" | "wrong";
export type DoppelAutonomy = "off" | "ask" | "auto";
export type DoppelDependabotMerge = "off" | "patch" | "minor";

/** The software lifecycle doppel keeps company through, in order. Mirror of
 *  `raum_core::doppel::Stage`. */
export const DOPPEL_STAGES = ["ideate", "plan", "build", "review", "ship", "operate"] as const;
export type DoppelStage = (typeof DOPPEL_STAGES)[number];

/** Watches a standing instruction can switch off, with the lifecycle stage
 *  each belongs to. Mirror of `raum_core::doppel::WATCHES`. */
export const DOPPEL_WATCHES = [
  { id: "ideas", label: "Improvement ideas", short: "ideas", stage: "ideate" },
  { id: "sessions", label: "What sessions finish with", short: "sessions", stage: "build" },
  { id: "dependencies", label: "Dependency research", short: "dependencies", stage: "plan" },
  {
    id: "pull_requests",
    label: "Pull requests waiting on you",
    short: "pull requests",
    stage: "review",
  },
  { id: "ci", label: "Failing CI on the default branch", short: "CI", stage: "ship" },
  { id: "dependabot_prs", label: "Dependabot pull requests", short: "Dependabot", stage: "ship" },
  { id: "security_alerts", label: "Security alerts", short: "security alerts", stage: "ship" },
  { id: "audit", label: "Dependency audits", short: "audits", stage: "ship" },
  { id: "deployments", label: "Failing deployments", short: "deployments", stage: "operate" },
  { id: "issues", label: "New issues", short: "issues", stage: "operate" },
  {
    id: "operations",
    label: "Health checks of the running system",
    short: "health checks",
    stage: "operate",
  },
  { id: "tidy", label: "Tidying up", short: "tidying up", stage: "build" },
  { id: "logs", label: "Error counts from logs", short: "logs", stage: "operate" },
] as const;

export const doppelWatchLabel = (id: string): string =>
  DOPPEL_WATCHES.find((w) => w.id === id)?.label ?? id.replace(/_/g, " ");

/** A watch named the way it reads inside a sentence ("checked CI and issues"). */
export const doppelWatchShort = (id: string): string =>
  DOPPEL_WATCHES.find((w) => w.id === id)?.short ?? id.replace(/_/g, " ");

/** Mirror of `raum_core::doppel::DoppelItem`. */
export interface DoppelItem {
  id: string;
  title: string;
  why: string;
  kind: DoppelItemKind;
  evidence: string[];
  prompt: string;
  worktree?: string;
  status: DoppelItemStatus;
  createdAtMs: number;
  updatedAtMs: number;
  claimedBy?: string;
  claimedHarness?: AgentKind;
  note?: string;
  snoozedUntilMs?: number;
  dismissReason?: DoppelDismissReason;
  research?: string;
  watch?: string;
  sources?: string[];
  /** The session in `claimedBy` was started from doppel (a card's start or
   *  fix button, or a fix doppel dispatched on its own). */
  dispatched?: boolean;
  /** The look that raised this had read text written outside the project
   *  (an issue, someone's pull request, the web): doppel never starts a fix
   *  for it on its own. */
  outsideInput?: boolean;
  /** The pull request a fix started from doppel opened, as last seen. */
  pr?: DoppelPr;
  /** What a look wanted a stronger agent to do while that capability is set
   *  to "when I click": the card recommends it. */
  recommended?: "research" | "fix";
  /** The user answered the question whether to fix it with "Not now": it
   *  is not asked again, and no fix of it starts on its own. */
  fixNotNow?: boolean;
  /** When doppel started the session in `claimedBy`. */
  dispatchedAtMs?: number;
  /** That session was a fix doppel started on its own. */
  dispatchAuto?: boolean;
  /** The branch a fix was started on. */
  fixBranch?: string;
  /** The worktree a fix was started in; kept after its session is gone. */
  fixWorktree?: string;
  /** The last time a fix for this card could not start. */
  fixFailedAtMs?: number;
  closedAtMs?: number;
  /** The stage a custom watch or routine that raised this card declared;
   *  wins over the stage derived from its watch and kind. */
  sourceStage?: DoppelStage;
  /** Why the look that raised this was started, when doppel picked the work
   *  on its own: what the card's "Why this?" shows. */
  because?: string;
  /** The chat message the developer asked for it in. */
  requestedSeq?: number;
  /** Cards that joined this one: its fix and pull request settle them too. */
  joined?: DoppelJoinedCard[];
  /** The card this one joined; its work goes on there. */
  joinedInto?: string;
}

/** Mirror of `raum_core::doppel::JoinedCard`. */
export interface DoppelJoinedCard {
  id: string;
  title: string;
  why: string;
  prompt: string;
}

/** Mirror of `raum_core::doppel::FixPr`. */
export interface DoppelPr {
  number: number;
  url: string;
  state: "open" | "merged" | "closed";
  checks: "green" | "red" | "pending" | "none";
  /** Its title on GitHub, once polled. */
  title?: string;
  /** Lines it adds and removes, once polled. */
  additions?: number;
  deletions?: number;
}

/** How the user took a report, as kept in doppel's memory. Mirror of
 *  `raum_core::doppel::Response`. */
export type DoppelResponse = "none" | "acted" | "rejected" | "wrong" | "redundant";

/** Something doppel concluded about the developer from how its reports were
 *  taken. Mirror of `raum_core::doppel::Lesson`. */
export interface DoppelLesson {
  id: string;
  text: string;
  /** `values` (raise more of this), `avoids` (a higher bar for this),
   *  `habit` (how they work). */
  kind: "values" | "avoids" | "habit";
  createdAtMs: number;
  /** When the newest thing it rests on happened. */
  updatedAtMs: number;
  /** What it rests on: `P<seq>`, `S<seq>`, `E<id>`. */
  evidence?: string[];
}

/** How a lesson's kind is shown next to it. */
export const DOPPEL_LESSON_KIND_LABEL: Record<DoppelLesson["kind"], string> = {
  values: "acts on",
  avoids: "leaves alone",
  habit: "how you work",
};

export interface DoppelRun {
  atMs: number;
  strong: boolean;
  harness?: AgentKind;
  model: string;
  durationMs: number;
  costUsd?: number;
  outcome: "changed" | "nothing" | "failed";
  added: number;
  resolved: number;
  error?: string;
  /** What the run was for. Absent from runs recorded by older versions. */
  kind?: DoppelActivityKind;
  /** It studied the project. */
  study?: boolean;
  /** A scout researching a dependency. */
  scout?: boolean;
  /** Started by a click, not on its own. */
  manual?: boolean;
  /** What doppel picked this run for, when it picked the work on its own. */
  selection?: DoppelSelection;
  /** doppel started it because something was worth doing, with nothing new. */
  elective?: boolean;
}

/** What doppel can be doing right now. Mirror of
 *  `raum_core::doppel::ActivityKind`. */
export type DoppelActivityKind =
  /** Polling its watches on the heartbeat. */
  | "watching"
  /** Running allowed health checks. */
  | "probing"
  /** Merging Dependabot pull requests whose checks are green. */
  | "merging"
  /** A look at the project. */
  | "looking"
  /** Answering the user in the conversation. */
  | "answering"
  /** Studying how the project is built and deployed. */
  | "studying"
  /** Thinking over how its reports were taken. */
  | "reflecting"
  /** A stronger agent investigating a card, read-only. */
  | "researching"
  /** A stronger agent looking for improvement ideas, read-only. */
  | "ideas"
  /** A cheap scout researching a dependency online. */
  | "scouting"
  /** Creating a worktree and starting an agent on a fix. */
  | "starting_fix"
  /** One step of something doppel follows (an issue, an update, a tidy pass). */
  | "duty";

/** One thing doppel is doing right now. Mirror of
 *  `raum_core::doppel::DoppelActivity`. */
export interface DoppelActivity {
  kind: DoppelActivityKind;
  /** The card an investigation or a fix is about. */
  itemId?: string;
  /** What it is at right now: the dependency a scout researches, the
   *  command a probe runs, the pull request being merged (`#123`). */
  detail?: string;
  /** doppel started it on its own; nobody clicked. */
  auto: boolean;
  startedAtMs: number;
}

export interface DoppelRule {
  id: string;
  text: string;
  watch?: string;
  createdAtMs: number;
  /** doppel wrote this itself after its reports kept going unanswered. */
  learned?: boolean;
}

export interface DoppelMessage {
  seq: number;
  atMs: number;
  role: "user" | "doppel" | "event";
  text: string;
  itemId?: string;
  /** The seq of the message this one answers: on the user's message, the
   *  doppel message they replied to; on what a chat turn posts, the user's
   *  message it answers. */
  replyTo?: number;
  /** `explicit`: replied from the menu, or posted for that message;
   *  `probable`: the newest doppel message before it. */
  replyCertainty?: "explicit" | "probable";
  /** The run that posted it. */
  runId?: string;
  /** A message the user wrote to every project. Absent: one project. */
  scope?: DoppelScope;
  /** How far doppel got reading the user's message for changes; absent on
   *  doppel's own rows and on messages from before. */
  ingest?: DoppelIngestState;
  /** The duty a row is about (plan 40). */
  dutyId?: string;
  /** A row that interrupts (plan 40). */
  urgent?: boolean;
}

/** Who a message to doppel is for. */
export type DoppelScope = "project" | "all";

/** `pending`: stored, not read yet; `answering`: its changes are saved and
 *  the answer is being written; `failed`: it could not be read. */
export type DoppelIngestState = "pending" | "answering" | "done" | "failed";

/** What became of one change a message asked for. */
export type DoppelEffectState =
  | "applied"
  | "awaiting"
  | "declined"
  | "refused"
  | "undone"
  | "failed"
  | "recorded";

/** One answer under a question about a change. */
export interface DoppelEffectChoice {
  choice: "accept" | "accept_all" | "decline";
  label: string;
}

/** One change a message asked for, as the backend words it: the UI shows
 *  `line`, `choices`, `outcome` and `undoLabel` and never branches on
 *  `kind`. */
export interface DoppelEffect {
  id: number;
  /** The user's message it came from. */
  messageSeq: number;
  ord: number;
  /** `instruction`, `task`, `note`, … */
  kind: string;
  state: DoppelEffectState;
  /** The row that reports it: the receipt, or the question it waits under. */
  receiptSeq?: number | null;
  itemId?: string | null;
  line: string;
  /** Buttons while it waits for an answer. */
  choices: DoppelEffectChoice[];
  /** "Undo: remove the card", while it can be undone. */
  undoLabel?: string | null;
  /** The answer it got ("Saved."), once answered. */
  outcome?: string | null;
}

/** Older messages of one project's chat, with their effects. */
export interface DoppelThreadPage {
  messages: DoppelMessage[];
  effects: DoppelEffect[];
  /** Nothing older is left. */
  atStart: boolean;
}

export interface DoppelFact {
  id: string;
  topic: string;
  text: string;
  atMs: number;
  /** Who stands behind it (`doppel/origin.rs`). Missing from older builds. */
  origin?: DoppelKnowledgeOrigin;
}

/** Who stands behind a fact, a commitment or a focus. Mirror of
 *  `raum_core::doppel::Origin`. */
export type DoppelKnowledgeOrigin =
  | "developer_typed"
  | "developer_click"
  | "observed_by_code"
  | "model_from_project"
  | "model_from_outside_text"
  | "unknown";

export type DoppelProbeStatus = "proposed" | "allowed" | "denied";

/** A read-only command doppel runs on the heartbeat to observe the system. */
export interface DoppelProbe {
  id: string;
  command: string;
  purpose: string;
  status: DoppelProbeStatus;
  createdAtMs: number;
  lastRunMs: number;
  lastExit?: number;
  lastOutput: string;
  /** Why it no longer runs, whatever its status: it reads log lines. */
  paused?: string;
}

/** Where doppel is in getting to know a project. `waiting` and `failed` say
 *  why in `reason`. */
export type DoppelHydrationState = "pending" | "waiting" | "running" | "done" | "failed";

/** What a hydration run reads at the moment: the docs, the past chats of
 *  every harness, or where and how the project runs. */
export type DoppelHydrationPhase = "files" | "chats";

/** doppel getting to know a project: reading its files and past chats
 *  once, then what changed. Mirror of `Knowledge.hydration`
 *  in `raum_core::doppel::knowledge`. */
export interface DoppelHydration {
  state: DoppelHydrationState;
  /** Only while running. */
  phase?: DoppelHydrationPhase;
  startedAtMs: number;
  finishedAtMs: number;
  /** Past sessions and project files the last study's passes were shown. */
  sessionsRead: number;
  filesRead: number;
  /** Why it waits or failed; on `done`, what it could not read, if anything. */
  reason?: string;
}

/** Where a log target's errors are read: `kubectl logs`, `fly logs`, or one
 *  of the two fixed Azure queries (Application Insights, Log Analytics). */
export type DoppelLogProvider = "kubernetes" | "fly" | "app_insights" | "log_analytics";

/** A place doppel counts errors in. Mirror of `LogTarget` in
 *  `raum_core::doppel::knowledge`. Only the owner's click in the check
 *  question allows one. */
export interface DoppelLogTarget {
  id: string;
  provider: DoppelLogProvider;
  /** Code-made: "deploy/web in namespace app", "Application Insights `web-ai`". */
  label: string;
  status: DoppelProbeStatus;
  origin: "chat" | "commitment" | "probe" | "understanding";
  createdAtMs: number;
  coveredUntilMs: number;
  /** The project model's part (entry id) it reads errors for. */
  part?: string;
  /** Why its reads fail, code-made; absent while they work. */
  failing?: string;
}

export interface DoppelKnowledge {
  facts: DoppelFact[];
  probes: DoppelProbe[];
  /** Absent from older backends. */
  logTargets?: DoppelLogTarget[];
  lastStudyMs: number;
  /** Absent from older backends; read it through {@link doppelHydration}. */
  hydration?: DoppelHydration;
}

export interface DoppelSettings {
  research: DoppelAutonomy;
  fix: DoppelAutonomy;
  observe: DoppelAutonomy;
  autoMergeDependabot: DoppelDependabotMerge;
  heartbeatMinutes: number;
  ideasDays: number;
  /** How much doppel does in each stage of the work; null until the
   *  one-time setup ran, absent from older backends. */
  lifecycle?: DoppelLifecycle | null;
}

/** How much doppel takes off the developer's hands in one stage: mirror of
 *  `raum_core::config::Level`. */
export type DoppelLevel = "tell" | "prepare" | "handle" | "merge";

/** A stage of the developer's work: mirror of `raum_core::config::WorkStage`. */
export type DoppelWorkStage =
  | "plan"
  | "build"
  | "review"
  | "test"
  | "release"
  | "deploy"
  | "operate"
  | "maintain";

export type DoppelLifecycle = Record<DoppelWorkStage, DoppelLevel>;

export const DOPPEL_WORK_STAGES: readonly DoppelWorkStage[] = [
  "plan",
  "build",
  "review",
  "test",
  "release",
  "deploy",
  "operate",
  "maintain",
];

/** What the setup suggests: mirror of `Lifecycle::default`. Work that ends
 *  in a pull request whose checks say whether it holds is handled up to the
 *  pull request, dependency updates are merged; what needs judgment is
 *  prepared; deploying is only watched. */
export const DOPPEL_SUGGESTED_LIFECYCLE: Readonly<DoppelLifecycle> = {
  plan: "prepare",
  build: "handle",
  review: "prepare",
  test: "handle",
  release: "prepare",
  deploy: "tell",
  operate: "prepare",
  maintain: "merge",
};

/** Stages doppel at most prepares: other people's words, and production.
 *  Mirror of `WorkStage::can_be_handled`. */
export const doppelStageCanBeHandled = (stage: DoppelWorkStage): boolean =>
  stage !== "plan" && stage !== "review" && stage !== "deploy";

/** Stages where doppel may merge its own work: a merge there only lands
 *  code. Mirror of `WorkStage::can_be_merged`. */
export const doppelStageCanBeMerged = (stage: DoppelWorkStage): boolean =>
  stage === "build" || stage === "test" || stage === "maintain";

/** Global preferences as stored in config.toml. */
export interface DoppelPreferences {
  lifecycle?: DoppelLifecycle | null;
  enabled: boolean;
  research: DoppelAutonomy;
  fix: DoppelAutonomy;
  observe: DoppelAutonomy;
  auto_merge_dependabot: DoppelDependabotMerge;
  heartbeat_minutes: number;
  daily_run_cap: number;
  daily_strong_cap: number;
  daily_scout_cap: number;
  plan_ceiling_percent: number;
  /** US cents per rolling 24 h across all projects; 0 = no limit. */
  daily_budget_cents: number;
  banners: boolean;
  /** The harness doppel runs on; absent = whichever the project uses. */
  harness?: AgentKind | null;
}

export type DoppelPreferencesPatch = Partial<
  Omit<DoppelPreferences, "enabled" | "harness" | "lifecycle">
> & {
  /** `"auto"` unpins it. */
  harness?: AgentKind | "auto";
};

/** Mirror of `commands::doppel::PlanShare`: doppel's part of a plan window,
 *  in the window's percent and in API-equivalent dollars. */
export interface DoppelPlanShare {
  /** `5h`, `7d`, … */
  label: string;
  /** How full the window is, everyone's use together. */
  usedPercent: number;
  /** doppel's part of it; `null` when it cannot be told yet. */
  doppelPercent: number | null;
  doppelUsd: number;
  resetsAtMs: number | null;
}

/** Mirror of `doppel::tempo::Pace`. */
export type DoppelPace = "full" | "saving" | "low" | "spent";

/** Mirror of `doppel::trust::Capability`: what waits for a click until the
 *  user lets doppel do it on its own. */
export type DoppelCapability = "research" | "fix" | "observe";
export interface DoppelPermissionOffer {
  capability: DoppelCapability;
  /** How often the user did it themselves. */
  times: number;
}

/** What a capability is, for "may I … on my own?" and "it may …". */
export const DOPPEL_CAPABILITY_LABEL: Record<DoppelCapability, string> = {
  research: "start investigations",
  fix: "start fixes in a new worktree",
  observe: "run the read-only health checks it proposes",
};

/** Mirror of `commands::doppel::DoppelView`. */
export interface DoppelView {
  projectSlug: string;
  enabled: boolean;
  paused: boolean;
  /** A look, a chat answer, a study or a reflection holds the project's one
   *  model slot. What exactly is in `activity`. */
  running: boolean;
  /** Everything doppel is doing for this project right now; see
   *  {@link doppelActivity} for the one the face shows. Absent from older
   *  backends, which only say `running` and `researching`. */
  activity?: DoppelActivity[];
  /** How often doppel checks the project. */
  tempo: DoppelTempo;
  /** Percent of the plan in use, as a harness last reported it. */
  planUsedPercent: number | null;
  /** doppel is holding its routine work back because the plan is nearly used. */
  backingOff: boolean;
  /** The day's dollar budget in US cents (0 = none), what doppel's runs and
   *  the sessions it started reported as cost in the last 24 h across every
   *  project, and whether that budget is spent. */
  dailyBudgetCents: number;
  spentTodayUsd: number;
  budgetSpent: boolean;
  /** How full the plan may get before doppel steps aside (0 = no ceiling). */
  planCeilingPercent: number;
  /** What doppel used of the plan window it paces itself against, on a
   *  subscription the usage readout has measured. */
  planShare: DoppelPlanShare | null;
  /** How freely doppel works with what is left of the budget. */
  pace: DoppelPace;
  /** What doppel asks to do on its own from now on, because the user kept
   *  doing it themselves. */
  permissionOffers: DoppelPermissionOffer[];
  scoutsToday: number;
  dailyScoutCap: number;
  researching: string[];
  harness: AgentKind | null;
  model: string;
  strongHarness: AgentKind | null;
  /** A fix the user clicks runs where raum can keep it from pushing, so
   *  raum asks before it pushes the commit. */
  fixAsksBeforePush: boolean;
  strongModel: string;
  items: DoppelItem[];
  closed: DoppelItem[];
  rules: DoppelRule[];
  thread: DoppelMessage[];
  unseen: number;
  lastRun: DoppelRun | null;
  lastBeatMs: number;
  runsToday: number;
  strongRunsToday: number;
  costTodayUsd: number | null;
  dailyRunCap: number;
  dailyStrongCap: number;
  tokensToday: number;
  strongTokensToday: number;
  dispatchedTokensToday: number;
  knowledge: DoppelKnowledge;
  /** When each watch last got an answer (watch id → ms). */
  checkedAtMs: Record<string, number>;
  /** Watches that could not be read on the last heartbeat, with why. */
  blind: Record<string, string>;
  /** What doppel has learned about the developer; forgettable one by one. */
  lessons: DoppelLesson[];
  settings: DoppelSettings;
  /** Every source of this project: built-in watches, custom watches and
   *  routines, with whether each runs. Health is in `checkedAtMs` / `blind`
   *  under the same id. Absent from older backends. */
  sources?: DoppelSource[];
  /** The settings in force for this project and which file set them;
   *  `settings` and `enabled` above are the global ones. */
  projectConfig?: DoppelProjectConfig;
  /** doppel's one open question about where the project stands. */
  situationQuestion?: DoppelSituationQuestion;
  /** doppel's one open question which read-only checks it may run. */
  checkQuestion?: DoppelCheckQuestion;
  /** A DOPPEL.md or `.raum.toml` instructions nobody approved as they are
   *  now, one per path (Allow / Not this one; plan 70 A6). */
  textApprovals?: DoppelTextApproval[];
  /** What the shown messages changed, for their receipts and questions. */
  effects: DoppelEffect[];
  /** What doppel follows here, live (plan 40). */
  duties: DoppelDuty[];
  /** The lines that told merges doppel made by itself, and where their
   *  Undo stands. Absent from older backends. */
  merges?: DoppelMergeLine[];
}

/** A line that told merges doppel made by itself. `undo`: something on it
 *  is merged and can be reverted; `reverting`: a revert waits for its
 *  checks; `reverted`; `yours`: a revert doppel opened is the user's now. */
export interface DoppelMergeLine {
  seq: number;
  state: "undo" | "reverting" | "reverted" | "yours";
}

/** The newest of `seqs` that told merges doppel made by itself. */
export function doppelMergeLine(
  lines: readonly DoppelMergeLine[] = [],
  seqs: readonly number[],
): DoppelMergeLine | undefined {
  return [...seqs]
    .sort((a, b) => b - a)
    .map((seq) => lines.find((l) => l.seq === seq))
    .find((l) => l !== undefined);
}

/** Undo on a merge line: GitHub's own revert is opened for each merge it
 *  told, and doppel merges it once its checks pass. `null` when it went
 *  through, otherwise what went wrong. */
export async function undoDoppelMerges(slug: string, seq: number): Promise<string | null> {
  try {
    await invoke("doppel_undo_merges", { projectSlug: slug, seq });
    return null;
  } catch (e) {
    return sentence(e, "The revert could not be opened.");
  }
}

/** Where a custom source, or a project setting, was declared. */
export type DoppelOrigin = "global" | "project" | "repo";

/** Mirror of `raum_core::doppel::sources::SourceView`. */
export interface DoppelSource {
  id: string;
  kind: "builtin" | "watch" | "routine";
  label: string;
  stage: DoppelStage;
  origin?: DoppelOrigin;
  feed?: "github" | "local" | "internal";
  /** What it reads can be written by anyone (an issue, a web page). */
  outsideWritten: boolean;
  status: "active" | "needs_consent" | "denied" | "refused" | "muted" | "off";
  consentHash?: string;
  reason?: string;
  command?: string;
  everyMinutes?: number;
  report?: "failure" | "change";
  lastRunMs?: number;
  lastExit?: number;
  lastOutput?: string;
  schedule?: string;
  instruction?: string;
  lastFiredMs?: number;
  nextDueMs?: number;
}

/** Mirror of `commands::doppel::ProjectDoppel`. */
export interface DoppelProjectConfig {
  enabled: boolean;
  paused: boolean;
  settings: DoppelSettings;
  /** `project.toml` has a `[doppel]` table. */
  local: boolean;
  /** `.raum.toml` has a `[doppel]` table. */
  repo: boolean;
  /** Settings in force here that a project file set (config key names). */
  overridden: { key: string; from: DoppelOrigin }[];
  /** What `.raum.toml` asked for and may not do (config key names). */
  ignored: string[];
}

// ── Where a project stands ───────────────────────────────────────────────
// Mirrors of `raum_core::doppel::situation` and `commands::doppel::picture`.

export type DoppelWorkKind = "tidy" | "maintain" | "respond" | "evolve" | "operate";
export type DoppelRung = "due" | "commitment" | "demand" | "focus" | "upkeep";
/** What a selection starts: a look, or one step of a duty. (`DoppelAction`
 *  is a card's action.) */
export type DoppelSelectionAction = { action: "look" } | { action: "duty_step"; dutyId: string };

/** What doppel picked to work on with nothing new to go on. */
export interface DoppelSelection {
  rung: DoppelRung;
  kind: DoppelWorkKind;
  action: DoppelSelectionAction;
  subject: string;
  /** One line in the user's voice, made by code. */
  reason: string;
  /** The same line as the look was told it. */
  because: string;
  evidenceAtMs: number;
  /** Picked for a focus doppel guessed. */
  guess: boolean;
}

/** Whether people rely on a release or a service. Only the user says so. */
export type DoppelSupport =
  | { state: "unasked" }
  | { state: "asked"; atMs: number }
  | { state: "confirmed"; atMs: number }
  | { state: "declined"; atMs: number };

export interface DoppelCommitment {
  /** `release`, `service:<env>`, `service:files` or `promise:<id>`. */
  id: string;
  kind: "release" | "service" | "promise";
  /** The tag, the environment, or the promise in the user's words. */
  subject: string;
  atMs: number;
  seenMs: number;
  dueMs?: number;
  about?: string;
  origin: DoppelKnowledgeOrigin;
  support: DoppelSupport;
}

export interface DoppelFocusEvidence {
  kind: "prompt" | "commit" | "message";
  atMs: number;
  excerpt: string;
  reference?: string;
}

/** What the user is working toward: said by them, or guessed by doppel. */
export interface DoppelFocus {
  id: string;
  text: string;
  kind: DoppelWorkKind;
  setBy: "owner" | "drafted";
  origin: DoppelKnowledgeOrigin;
  evidence: DoppelFocusEvidence[];
  atMs: number;
  dueMs?: number;
  expiresMs: number;
}

/** How the project is being worked on. `unknown` (could not read) is never
 *  idle. */
export type DoppelWorkState =
  | { state: "active"; lastWorkMs: number }
  | { state: "idle"; lastWorkMs: number }
  | { state: "none_seen" }
  | { state: "unknown" };

export interface DoppelSituation {
  commitments: DoppelCommitment[];
  focus?: DoppelFocus;
  state: DoppelWorkState;
  outside?: { people: number; sinceMs: number; newestMs: number; newestNumber: number };
  /** `releases`, `deployments`, `authors`, `git`, `sessions` → why it could
   *  not be read. */
  blind: Record<string, string>;
  /** What doppel would pick here on its own now. */
  next?: DoppelSelection;
  /** What it last picked here on its own. */
  last?: DoppelSelection & { atMs: number };
}

/** doppel asks whether it may follow a DOPPEL.md or `.raum.toml`
 *  instructions as they are now (plan 70 A6). The text is code-made;
 *  `preview` is what "Show the file" expands (redacted, at most 6000
 *  characters). */
export interface DoppelTextApproval {
  path: string;
  blob: string;
  text: string;
  preview: string;
  askedMs: number;
}

/** The user's Allow or Not this one under a text approval. Only a click
 *  calls it. Resolves to the sentence to show; rejects when the file
 *  changed again since (doppel then asks about the new version). */
export async function answerDoppelTextApproval(
  projectSlug: string,
  path: string,
  blob: string,
  allow: boolean,
): Promise<string> {
  return invoke<string>("doppel_text_approve", { projectSlug, path, blob, allow });
}

/** doppel's one open question about a project (Yes or No in the chat). */
export interface DoppelSituationQuestion {
  id: string;
  text: string;
  askedMs: number;
}

/** What doppel holds about one project, for its settings. */
export interface DoppelProjectPicture {
  projectSlug: string;
  /** Live, the user's first, then by date, then the oldest. */
  owed: DoppelDuty[];
  /** Settled in the last seven days, newest first. */
  settled: DoppelDuty[];
  checkedAtMs: Record<string, number>;
  blind: Record<string, string>;
  situation: DoppelSituation;
}

export const doppelProjectPicture = (slug: string) =>
  invoke<DoppelProjectPicture>("doppel_project_picture", { projectSlug: slug });

// ── What doppel owes (plan 40) ───────────────────────────────────────────

/** `publish`: the learning plan's; `respond` to
 *  `operate`: the work kinds (plan 60). An older or newer kind the backend
 *  does not know arrives as `other`. */
export type DoppelDutyKind =
  | "verify"
  | "condition"
  | "fix"
  | "decision"
  | "publish"
  | "respond"
  | "maintain"
  | "tidy"
  | "evolve"
  | "operate"
  | "other";
export type DoppelDutyState = "open" | "waiting" | "blocked" | "done" | "dropped";
/** Who moves next. */
export type DoppelActor = "doppel" | "developer" | "agent" | "outside";

/** Mirror of `raum_core::doppel::duty::DutyView`: something doppel follows
 *  until it is settled. */
export interface DoppelDuty {
  id: string;
  kind: DoppelDutyKind;
  state: DoppelDutyState;
  nextActor: DoppelActor;
  title: string;
  result: string | null;
  dueMs: number | null;
  retryAtMs: number | null;
  itemId: string | null;
  createdAtMs: number;
  updatedAtMs: number;
  closedAtMs: number | null;
  link: string | null;
  checkedAtMs: number;
  /** What the user may do about it: `done`, `drop`, and a work kind's own
   *  (`investigate`, `fix`, `schedule`, `hold`, `copy_reply`, `cleanup`,
   *  `delete_branches`, `show_findings`, `explore`, `samples`). */
  actions: string[];
  /** A failure still reported: while one is live, nothing is all clear. */
  standing: boolean;
  /** The live duty standing in for this one. */
  coveredBy: string | null;
  /** An error a log target showed: the target and the error's signature,
   *  what Show examples asks for. */
  target?: string;
  sig?: string;
  /** A tidy pass's cleanup proposals, by title: one Open a cleanup PR each. */
  cleanups?: string[];
  /** What a fix of a project's dependency updates would update, when there
   *  are several packages: the user leaves one out or takes it back in. */
  fixes?: DoppelFixChoice[];
}

/** One package a fix would update. */
export interface DoppelFixChoice {
  package: string;
  /** The fixed version it moves to. */
  to: string;
  severity: string;
  leftOut: boolean;
}

/** The result a step waiting for the budget leaves (`duty::work::step_gate`, written by
 * `duty::work::apply_deferral`; it is tried again in an hour). The same text as
 * `raum_core::doppel::duty::work::BUDGET_WAIT`; a Rust test
 * (`the_budget_wait_is_the_text_the_frontend_reads`) checks that they match. */
export const DOPPEL_BUDGET_WAIT = "Waiting for the budget";

export const doppelDutyLive = (d: Pick<DoppelDuty, "state">): boolean =>
  d.state === "open" || d.state === "waiting" || d.state === "blocked";

/** Failures still reported, each by the title of what stands in for it
 *  (its cover, when it has a live one), with since when it fails and when
 *  it was last checked. */
function standingDuties(
  duties: readonly DoppelDuty[] | undefined,
): { title: string; sinceMs: number; checkedAtMs: number }[] {
  const all = duties ?? [];
  return all
    .filter((d) => d.standing && doppelDutyLive(d))
    .map((d) => {
      const cover = d.coveredBy ? all.find((c) => c.id === d.coveredBy) : undefined;
      return { title: cover?.title ?? d.title, sinceMs: d.createdAtMs, checkedAtMs: d.checkedAtMs };
    });
}

/** "14:30" today, "tomorrow 09:00", else "2 Dec 14:30". */
export function doppelWhen(atMs: number, now: number): string {
  const time = doppelClock(atMs);
  if (sameDay(atMs, now)) return time;
  const tomorrow = new Date(now);
  tomorrow.setDate(tomorrow.getDate() + 1);
  if (sameDay(atMs, tomorrow.getTime())) return `tomorrow ${time}`;
  return `${doppelDate(atMs, now)} ${time}`;
}

/** One duty in a line, as the project's settings list it. */
export function doppelDutyLine(d: DoppelDuty, now: number): string {
  const due = d.dueMs != null && doppelDutyLive(d) ? ` · due ${doppelWhen(d.dueMs, now)}` : "";
  if (!doppelDutyLive(d)) {
    return `${d.title} — ${d.result ?? (d.state === "done" ? "done" : "no longer needed")}`;
  }
  if (d.standing) {
    return `${d.title} — since ${doppelAge(d.createdAtMs, now)} · checked ${doppelAge(d.checkedAtMs, now)} ago${due}`;
  }
  switch (d.nextActor) {
    case "developer":
      return `${d.title} — ${d.result ?? "waiting on you"}${due}`;
    case "doppel": {
      if (d.result === DOPPEL_BUDGET_WAIT) return `${d.title} — waiting for the budget${due}`;
      const next =
        d.retryAtMs != null && d.retryAtMs > now
          ? ` · next try ${doppelWhen(d.retryAtMs, now)}`
          : "";
      return `${d.title} — doppel is following it${next}${due}`;
    }
    case "agent":
      return `${d.title} — an agent is on it${due}`;
    case "outside":
      return `${d.title} — ${d.kind === "verify" ? "waiting on CI" : "waiting on others"}${due}`;
  }
}

/** What a project owes, in the groups its settings show, in this order;
 *  empty groups left out. */
export function doppelOwedGroups(
  p: Pick<DoppelProjectPicture, "owed" | "settled">,
): { heading: string; duties: DoppelDuty[] }[] {
  const by = (actor: DoppelActor) => p.owed.filter((d) => d.nextActor === actor);
  return [
    { heading: "Waiting on you", duties: by("developer") },
    { heading: "doppel is following", duties: by("doppel") },
    { heading: "An agent is on it", duties: by("agent") },
    { heading: "Waiting on others", duties: by("outside") },
    { heading: "Settled this week", duties: p.settled },
  ].filter((g) => g.duties.length > 0);
}

/** One of a work duty's own ⋯ entries (plan 60): `arg` is a cleanup's index.
 *  Resolves to the sentence the hint line shows (for `copy_reply`, the
 *  draft); rejects with the backend's reason. */
export async function actDoppelDuty(
  slug: string,
  id: string,
  action: string,
  arg?: string,
): Promise<string> {
  return (
    (await invoke<string>("doppel_duty_act", {
      projectSlug: slug,
      dutyId: id,
      action,
      arg: arg ?? null,
    })) ?? ""
  );
}

/** The redacted examples of one error a log target showed, for a popover:
 *  never posted to the thread. Empty when there are none any more. */
export async function doppelLogSamples(
  slug: string,
  target: string,
  sig: string,
): Promise<string[]> {
  try {
    return (await invoke<string[]>("doppel_log_samples", { projectSlug: slug, target, sig })) ?? [];
  } catch {
    return [];
  }
}

/** Stop (`denied`: kept, not proposed again) or remove a log target, from
 *  the project's settings. Allowing one is only the check question's. */
export async function setDoppelLogTarget(
  slug: string,
  id: string,
  change: "denied" | "removed",
): Promise<void> {
  await invoke("doppel_log_target_set", { projectSlug: slug, id, change });
}

/** Already done (`done`) or Not needed (`drop`) on a duty. Rejects with the
 *  backend's reason when the duty no longer offers it. */
export async function doppelDutySettle(
  slug: string,
  id: string,
  how: "done" | "drop",
): Promise<void> {
  await invoke("doppel_duty_settle", { projectSlug: slug, dutyId: id, how });
}

/** A live push question: a committed fix of doppel's that waits for the
 *  user's Allow before raum pushes it. Its message asks the question; only
 *  `answerDoppelPublish` settles it. */
export const doppelPublishQuestion = (duty: DoppelDuty | undefined): boolean =>
  duty !== undefined && duty.kind === "publish" && doppelDutyLive(duty);

/** Allow (push exactly the commit asked about and open the pull request) or
 *  Not this one. The commit and where it goes come from the duty, never from
 *  here. Resolves to the sentence for the hint line. */
export async function answerDoppelPublish(
  slug: string,
  dutyId: string,
  allow: boolean,
): Promise<string> {
  try {
    return await invoke<string>("doppel_publish_answer", { projectSlug: slug, dutyId, allow });
  } catch (e) {
    return String(e);
  }
}

// ── How doppel understands a project (plan 25) ──────────────────────────

export type DoppelLifeStage =
  | "product"
  | "stack"
  | "build"
  | "workflow"
  | "release"
  | "deploy"
  | "observe"
  | "dependencies"
  | "security";
export type DoppelSightStatus = "allowed" | "waiting" | "not_possible" | "unknown";

/** One note of the project model. Cites are rendered by the backend:
 *  `path:line`, "a Codex chat on 4 Dec", "you said so on 4 Dec", "you
 *  added it". */
export interface DoppelEntryView {
  id: string;
  slot: string;
  /** The slot in the owner's words ("where it runs"). */
  slotLabel: string;
  text: string;
  absent: boolean;
  cites: string[];
  origin: DoppelKnowledgeOrigin;
  /** Code or the developer can stand behind it. */
  verified: boolean;
}

/** Something doppel looks at for a stage, and whether it can. */
export interface DoppelSight {
  what: string;
  status: DoppelSightStatus;
  /** Why it cannot, for `not_possible`. */
  why?: string;
}

export interface DoppelStageView {
  stage: DoppelLifeStage;
  label: string;
  line: string;
  entries: DoppelEntryView[];
  now: string[];
  sights: DoppelSight[];
  gaps: string[];
}

/** One check of doppel's question, built by code from the project's files. */
export interface DoppelCheckItem {
  key: string;
  kind: "status" | "lookup_then_status" | "errors";
  label: string;
  /** The exact command; for `lookup_then_status` "{lookup} then {status}". */
  command: string;
  note?: string;
  leftOut: boolean;
}

/** doppel's one question which read-only checks it may run, answered with
 *  Allow or Not these. */
export interface DoppelCheckQuestion {
  id: string;
  askedMs: number;
  /** Asked under the first overview. */
  first: boolean;
  items: DoppelCheckItem[];
}

/** How doppel understands a project, for its settings: read-only. */
export interface DoppelUnderstanding {
  stages: DoppelStageView[];
  /** What a study in progress is doing. */
  studying: string | null;
  overviewMs: number | null;
  filesOnly: boolean;
  question: DoppelCheckQuestion | null;
}

export const getDoppelUnderstanding = (slug: string) =>
  invoke<DoppelUnderstanding>("doppel_understanding", { projectSlug: slug });

/** The owner's click on the check question: Allow (what is not left out) or
 *  Not these. */
export const answerDoppelChecks = (slug: string, questionId: string, allow: boolean) =>
  invoke<void>("doppel_checks_answer", { projectSlug: slug, questionId, allow });

/** Leave one check out of the open question. */
export const leaveOutDoppelCheck = (slug: string, questionId: string, key: string) =>
  invoke<void>("doppel_check_leave_out", { projectSlug: slug, questionId, key });

/** What the check question asks: "May I run these 3 read-only checks?",
 *  counting what is not left out. */
export function doppelChecksAsk(q: DoppelCheckQuestion): string {
  const n = q.items.filter((i) => !i.leftOut).length;
  if (n === 1) return "May I run this read-only check?";
  return n === 0 ? "May I run these read-only checks?" : `May I run these ${n} read-only checks?`;
}

/** The first line of the check question (plan 25 §3.11): what it asks,
 *  where and how often the checks run. */
export function doppelChecksHeading(q: DoppelCheckQuestion, everyMinutes: number): string {
  return `${q.first ? "" : "I found more I could check. "}${doppelChecksAsk(q)} They run on this computer with your own login, about every ${everyMinutes || 30} minutes, and I only speak up when something changes.`;
}

/** How an item of the check question reads: its label, the commands it
 *  runs in order, and what leaves the computer (an errors item). */
export function doppelCheckParts(item: DoppelCheckItem): {
  label: string;
  commands: string[];
  note?: string;
} {
  switch (item.kind) {
    case "lookup_then_status": {
      const at = item.command.indexOf(" then ");
      const commands =
        at < 0 ? [item.command] : [item.command.slice(0, at), item.command.slice(at + 6)];
      return { label: `${item.label}, after finding its resource group once`, commands };
    }
    case "errors":
      return { label: item.label, commands: [], note: item.note };
    default:
      return { label: item.label, commands: [item.command] };
  }
}

/** The user's Yes or No under doppel's question. Rejects with why it could
 *  not be taken (already answered, not saved). */
export async function doppelSituationAnswer(
  projectSlug: string,
  questionId: string,
  yes: boolean,
): Promise<void> {
  await invoke("doppel_situation_answer", { projectSlug, questionId, yes });
}

/** "Not right" on the focus (`focus`) or a commitment (its id). */
export async function doppelSituationForget(projectSlug: string, id: string): Promise<void> {
  await invoke("doppel_situation_forget", { projectSlug, id });
}

/** "2 Dec", with the year when it is not this year's. */
export function doppelDate(atMs: number, now: number): string {
  const d = new Date(atMs);
  const label = `${d.getDate()} ${MONTHS[d.getMonth()]}`;
  return d.getFullYear() === new Date(now).getFullYear() ? label : `${label} ${d.getFullYear()}`;
}

const sameDay = (a: number, b: number) => new Date(a).toDateString() === new Date(b).toDateString();

/** When the project was last worked on, as its settings say it. */
export function doppelWorkStateLabel(s: DoppelWorkState, now: number): string {
  switch (s.state) {
    case "active":
    case "idle":
      return sameDay(s.lastWorkMs, now)
        ? "Worked on: today"
        : `Last worked on: ${doppelDate(s.lastWorkMs, now)}`;
    case "none_seen":
      return "No work seen yet.";
    case "unknown":
      return "Could not tell when it was last worked on.";
  }
}

/** What doppel picked, in one line: its reason, made by code. */
export function doppelSelectionLine(s: DoppelSelection): string {
  return s.reason.trim();
}

export type DoppelTempo = "active" | "production" | "quiet";

export type DoppelRunSkip =
  | "disabled"
  | "paused"
  | "already_running"
  | "session_working"
  | "nothing_new"
  | "daily_cap"
  | "no_harness"
  | "unknown_project"
  | "plan_nearly_used"
  | "budget_spent"
  | "saving_budget"
  | "not_saved";

/** What the face shows. `attention` is the only state with a coloured count. */
export type DoppelPresence = "off" | "paused" | "thinking" | "attention" | "idle";

/** The posture each kind of work shows: reading glasses while it studies the
 *  project, a magnifier while it researches (a card, ideas, a dependency), a
 *  slow scan while the heartbeat checks, merges and probes, looking around
 *  for a look, an answer, a reflection or a fix being started. */
export function doppelActivityMood(kind: DoppelActivityKind): DoppelMood {
  switch (kind) {
    case "studying":
      return "reading";
    case "researching":
    case "ideas":
    case "scouting":
      return "searching";
    case "watching":
    case "probing":
    case "merging":
      return "watching";
    default:
      return "thinking";
  }
}

/**
 * How the face carries a presence: asleep when off or paused, perked up when
 * something is new for you, calm when all is clear, and while doppel is busy
 * the posture of what it is doing (`activity`, see {@link doppelActivityMood}).
 * Something new wins over the activity by default, so the count next to the
 * face in the top row still reads; where the user looks to see what doppel is
 * doing (the chat header) `activityFirst` lets the activity win.
 */
export function doppelMood(
  presence: DoppelPresence,
  activity: Pick<DoppelActivity, "kind"> | null = null,
  opts: { activityFirst?: boolean } = {},
): DoppelMood {
  if (presence === "off") return "asleep";
  if (activity && (opts.activityFirst || presence !== "attention")) {
    return doppelActivityMood(activity.kind);
  }
  switch (presence) {
    case "paused":
      return "asleep";
    case "thinking":
      return "thinking";
    case "attention":
      return "attention";
    default:
      return "idle";
  }
}

// ── What doppel is doing ─────────────────────────────────────────────────

/** Which activity is said when several run at once, most telling first. */
const ACTIVITY_RANK: Record<DoppelActivityKind, number> = {
  starting_fix: 0,
  studying: 1,
  researching: 2,
  ideas: 2,
  answering: 3,
  looking: 4,
  duty: 4,
  scouting: 5,
  reflecting: 6,
  probing: 7,
  merging: 7,
  watching: 7,
};

/** Kinds a newer backend may report go last. */
const activityRank = (kind: DoppelActivityKind): number => ACTIVITY_RANK[kind] ?? 99;

const ACTIVITY_PHRASE: Record<DoppelActivityKind, string> = {
  watching: "checking the watches",
  probing: "running health checks",
  merging: "merging dependency updates",
  looking: "checking",
  answering: "answering",
  studying: "studying the project",
  reflecting: "thinking over what it learned",
  researching: "investigating",
  ideas: "looking for ideas",
  scouting: "researching dependencies",
  starting_fix: "starting a fix",
  duty: "following up",
};

/** Everything doppel is doing for a project right now. An older backend only
 *  says whether a look runs and what is being investigated (`""` for ideas);
 *  those stand in for the list while it is empty. */
export function doppelActivities(
  view: Pick<DoppelView, "activity" | "running" | "researching">,
): DoppelActivity[] {
  if (view.activity && view.activity.length > 0) return view.activity;
  const legacy: DoppelActivity[] = view.researching.map((id) =>
    id
      ? { kind: "researching", itemId: id, auto: false, startedAtMs: 0 }
      : { kind: "ideas", auto: false, startedAtMs: 0 },
  );
  if (view.running) legacy.push({ kind: "looking", auto: false, startedAtMs: 0 });
  return legacy;
}

/** The one thing to say doppel is doing for a project, by importance: a fix
 *  being started, studying the project, an investigation, an answer, a look,
 *  a dependency scout, a reflection, then the heartbeat's own checks. The
 *  longest-running wins a tie, so the line does not flip back and forth. */
export function doppelActivity(
  view: Pick<DoppelView, "activity" | "running" | "researching">,
): DoppelActivity | null {
  const list = doppelActivities(view);
  if (list.length === 0) return null;
  return [...list].sort(
    (a, b) => activityRank(a.kind) - activityRank(b.kind) || a.startedAtMs - b.startedAtMs,
  )[0]!;
}

/** An activity and the project it is for. */
export type DoppelActivityAt = DoppelActivity & { projectSlug: string };

/** The one activity across projects (switched-on ones only), the active
 *  project's first among equals. */
function topActivity(views: DoppelView[], activeSlug: string | undefined): DoppelActivityAt | null {
  const all = views
    .filter((v) => doppelPresence(v) !== "off")
    .flatMap((v) => doppelActivities(v).map((a) => ({ ...a, projectSlug: v.projectSlug })));
  all.sort(
    (a, b) =>
      activityRank(a.kind) - activityRank(b.kind) ||
      Number(b.projectSlug === activeSlug) - Number(a.projectSlug === activeSlug) ||
      a.startedAtMs - b.startedAtMs,
  );
  return all[0] ?? null;
}

/** What doppel is doing, in a few words: "studying the project — reading 31
 *  chats…", "researching tokio…", "starting a fix…". */
export function doppelActivityPhrase(activity: Pick<DoppelActivity, "kind" | "detail">): string {
  const detail = activity.detail?.trim();
  // A scout's detail is the dependency's name, a probe's its command, a
  // merge's the pull request (`#123`).
  if (detail && activity.kind === "scouting") return `researching ${detail}…`;
  if (detail && activity.kind === "probing") return `running ${detail}…`;
  if (detail && activity.kind === "merging") return `merging dependency update ${detail}…`;
  const what = ACTIVITY_PHRASE[activity.kind] ?? String(activity.kind).replace(/_/g, " ");
  return `${what}${detail ? ` — ${detail}` : ""}…`;
}

/** `12s`, `4m`, `2h` — how long something has been running. */
export function doppelElapsed(startedAtMs: number, now: number): string {
  const secs = Math.max(0, Math.floor((now - startedAtMs) / 1000));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  return `${Math.floor(mins / 60)}h`;
}

const [views, setViews] = createStore<Record<string, DoppelView>>({});

export const doppelView = (slug: string | undefined): DoppelView | undefined =>
  slug ? views[slug] : undefined;

/** Every project view loaded so far. Reactive. */
export const allDoppelViews = (): DoppelView[] => Object.values(views);

export const doppelAttribution = (item: Pick<DoppelItem, "title">): string =>
  `Started by doppel for: ${item.title}`;

/** The doppel item a session was started for, if doppel started it. */
export function doppelItemForSession(
  sessionId: string | null | undefined,
): { slug: string; item: DoppelItem } | undefined {
  if (!sessionId) return undefined;
  for (const view of Object.values(views)) {
    const item =
      view.items.find((i) => i.dispatched && i.claimedBy === sessionId) ??
      view.closed.find((i) => i.dispatched && i.claimedBy === sessionId);
    if (item) return { slug: view.projectSlug, item };
  }
  return undefined;
}

// Whether doppel's space is shown lives in its own module (`doppelSpace.ts`),
// so the navigation helper and the native grid can read it.
export {
  type DoppelInboxState,
  closeDoppelInbox,
  doppelChatProject,
  doppelInbox,
  doppelSpaceOpen,
  openDoppelInbox,
  showDoppelProject,
  toggleDoppelInbox,
} from "./doppelSpace";

/** The project a doppel OS banner is about: its click carries
 *  `doppel:<slug>` where other banners carry a session id. */
export function doppelBannerProject(sessionId: string): string | null {
  return sessionId.startsWith("doppel:") ? sessionId.slice("doppel:".length) || null : null;
}

/** The face's one-off reactions. A fresh object every time, so the same
 *  reaction twice plays twice. */
const [reaction, setReaction] = createSignal<{ kind: DoppelReaction; at: number } | null>(null);
export const doppelReaction = reaction;

/** Have the face react: `perk` for something urgent, `cheer` for something
 *  handled, `send` for an agent it started off on a fix. */
export function doppelReact(kind: DoppelReaction): void {
  setReaction({ kind, at: Date.now() });
}

/** Persisted flags (one-time intro, first looks). Storage can be missing or
 *  throw (private mode, tests); then they hold for this session only. */
const memoryFlags = new Set<string>();
function readFlag(key: string): boolean {
  if (memoryFlags.has(key)) return true;
  try {
    return localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}
function writeFlag(key: string): void {
  memoryFlags.add(key);
  try {
    localStorage.setItem(key, "1");
  } catch {
    /* in-memory only */
  }
}

const INTRO_KEY = "raum:doppel-intro-read";
const [introRead, setIntroRead] = createSignal(readFlag(INTRO_KEY));

/** Whether the user has had doppel explained: the onboarding step, or the
 *  one-time introduction in the chat. */
export const doppelIntroRead = introRead;

export function markDoppelIntroRead(): void {
  writeFlag(INTRO_KEY);
  setIntroRead(true);
}

const firstLookKey = (slug: string) => `raum:doppel-first-look:${slug}`;

export const resetDoppel = () => invoke<void>("doppel_reset");

let freshSetup = false;
export async function finishDoppelReset(): Promise<boolean> {
  if (!(await invoke<boolean>("doppel_reset_result"))) return false;
  memoryFlags.clear();
  setIntroRead(false);
  try {
    for (const key of Object.keys(localStorage)) {
      if (key === INTRO_KEY || key.startsWith(firstLookKey(""))) localStorage.removeItem(key);
    }
  } catch {
    // Storage can be unavailable, as in readFlag.
  }
  freshSetup = true;
  return true;
}

export function takeFreshDoppelSetup(): boolean {
  const pending = freshSetup;
  freshSetup = false;
  return pending;
}

/** Whether this project already had its first look started from here. */
export const doppelFirstLookStarted = (slug: string): boolean => readFlag(firstLookKey(slug));

export const markDoppelFirstLookStarted = (slug: string): void => writeFlag(firstLookKey(slug));

/** A project doppel has never looked at, that it could look at now. */
export function doppelNeedsFirstLook(view: DoppelView): boolean {
  return (
    view.enabled &&
    !view.paused &&
    view.harness != null &&
    view.lastRun == null &&
    !view.running &&
    !doppelFirstLookStarted(view.projectSlug)
  );
}

const projects = projectReader<DoppelView>(
  "doppel_get",
  (slug, view) => setViews(slug, reconcile(view)),
  () => Object.keys(views),
);
export const refreshDoppel = projects.refresh;
export const ensureDoppelListener = projects.subscribe;

/** Tell the backend whether the user is at the window, so it knows when they
 *  left and what a briefing has to cover. */
export const setDoppelPresence = (focused: boolean): Promise<void> =>
  invoke("doppel_presence", { focused })
    .then(() => undefined)
    .catch(() => undefined);

export const setDoppelEnabled = (enabled: boolean) => invoke("doppel_set_enabled", { enabled });

export const getDoppelPreferences = () => invoke<DoppelPreferences>("doppel_get_preferences");

export const configureDoppel = (patch: DoppelPreferencesPatch) =>
  invoke<void>("doppel_configure", { patch });

export const setDoppelPaused = (slug: string, paused: boolean) =>
  invoke("doppel_set_paused", { projectSlug: slug, paused });

export const dismissDoppelItem = (slug: string, id: string, reason: DoppelDismissReason) =>
  invoke("doppel_item_dismiss", { projectSlug: slug, id, reason });

export const snoozeDoppelItem = (slug: string, id: string, hours: number) =>
  invoke("doppel_item_snooze", { projectSlug: slug, id, hours });

export const restoreDoppelItem = (slug: string, id: string) =>
  invoke("doppel_item_restore", { projectSlug: slug, id });

/** The chat showed this project's content. `itemIds` are the cards that
 *  were actually on screen; only those count towards "seen and left alone". */
export const markDoppelSeen = (slug: string, itemIds: string[] = []) =>
  invoke("doppel_mark_seen", { projectSlug: slug, itemIds });

/** Answer doppel's question whether it may do something on its own in a
 *  project. Taking it back is said in the chat. Resolves with why it could
 *  not, else `null`. */
export async function setDoppelPermission(
  slug: string,
  capability: DoppelCapability,
  answer: "auto" | "keep_asking",
): Promise<string | null> {
  try {
    await invoke("doppel_permission_set", { projectSlug: slug, capability, answer });
    return null;
  } catch (e) {
    return errorText(e, "could not change that");
  }
}

export const setDoppelProbe = (slug: string, id: string, status: DoppelProbeStatus) =>
  invoke("doppel_probe_set", { projectSlug: slug, id, status });

export const forgetDoppelKnowledge = (slug: string, id: string) =>
  invoke("doppel_knowledge_forget", { projectSlug: slug, id });

export const forgetDoppelLesson = (slug: string, id: string) =>
  invoke("doppel_lesson_forget", { projectSlug: slug, id });

/** Tell doppel a fact, or give it a probe to run. Resolves with the reason
 *  when a probe was refused, else `null`. */
export async function addDoppelKnowledge(
  slug: string,
  text: string,
  asProbe: boolean,
): Promise<string | null> {
  try {
    await invoke("doppel_knowledge_add", { projectSlug: slug, text, asProbe });
    return null;
  } catch (e) {
    return typeof e === "string" ? e : "could not add that";
  }
}

/** Have doppel study the project's chats and infrastructure files now. */
export async function studyWithDoppel(slug: string): Promise<DoppelRunSkip | null> {
  try {
    await invoke("doppel_study", { projectSlug: slug });
    return null;
  } catch (e) {
    return asSkip(e);
  }
}

/** Watches and routines declared in the repository's `.raum.toml` that wait
 *  for the user's one-time OK; they never run before. */
export const doppelConsentRequests = (view: Pick<DoppelView, "sources">): DoppelSource[] =>
  (view.sources ?? []).filter((s) => s.status === "needs_consent");

/** Allow or deny a watch or routine from `.raum.toml`. Resolves with why it
 *  could not be recorded, else `null`. */
export async function setDoppelSourceConsent(
  slug: string,
  source: Pick<DoppelSource, "id" | "consentHash">,
  allow: boolean,
): Promise<string | null> {
  const { id, consentHash } = source;
  if (!consentHash) return "could not identify the definition to allow";
  try {
    await invoke("doppel_source_consent", { projectSlug: slug, id, consentHash, allow });
    return null;
  } catch (e) {
    return errorText(e, "could not record that");
  }
}

/** Mirror of the backend's `doppel-fix-started` event. */
export interface DoppelFixStartedEvent extends DoppelFixStarted {
  projectSlug: string;
  itemId: string;
  /** doppel started it on its own; nobody clicked. */
  auto: boolean;
}

/** Listen for fixes the backend started, clicked or on its own. */
export function listenDoppelFixStarted(
  handler: (event: DoppelFixStartedEvent) => void,
): Promise<() => void> {
  return listen<DoppelFixStartedEvent>("doppel-fix-started", (ev) => {
    if (ev.payload?.projectSlug && ev.payload.itemId) handler(ev.payload);
  }).catch(() => () => undefined);
}

/** Which lifecycle stage an item belongs to. Mirror of `DoppelItem::stage`. */
export function doppelStage(
  item: Pick<DoppelItem, "watch" | "kind"> & { sourceStage?: DoppelStage },
): DoppelStage {
  if (item.sourceStage) return item.sourceStage;
  const fromWatch = DOPPEL_WATCHES.find((w) => w.id === item.watch);
  if (fromWatch && fromWatch.id !== "sessions") return fromWatch.stage;
  return item.kind === "next" ? "plan" : "build";
}

export const DOPPEL_KIND_LABEL: Record<DoppelItemKind, string> = {
  loose_end: "loose end",
  gap: "gap",
  risk: "risk",
  next: "next step",
};

/** What can be done about an open card. */
export type DoppelAction = "start" | "investigate" | "fix";

export const DOPPEL_ACTION_LABEL: Record<DoppelAction, string> = {
  start: "Start a session here",
  investigate: "Investigate",
  fix: "Fix in a worktree",
};

/** What the action costs, said on the button that recommends it. */
export const DOPPEL_ACTION_COST: Record<DoppelAction, string> = {
  start: "opens a pane",
  investigate: "read-only",
  fix: "new worktree · opens PR",
};

/** Why a fix for a card raised from an issue, someone's pull request or the
 *  web is left to the user. */
export const DOPPEL_OUTSIDE_INPUT_NOTE =
  "Never started automatically: this came from text written outside the project.";

/** What an action does, for its tooltip. */
export function doppelActionTitle(
  action: DoppelAction,
  item: Pick<DoppelItem, "outsideInput">,
  view: Pick<DoppelView, "harness" | "strongHarness" | "strongRunsToday" | "dailyStrongCap">,
): string {
  switch (action) {
    case "start":
      return `Opens a ${view.harness ? kindDisplayLabel(view.harness) : "harness"} session here, in this project, with this task. You stay in control of it.`;
    case "investigate":
      return `A stronger model looks into it without changing anything and reports back on this card. ${view.strongRunsToday} of ${view.dailyStrongCap} used today.`;
    case "fix": {
      const who = view.strongHarness ? kindDisplayLabel(view.strongHarness) : "the stronger agent";
      const what = `Creates a new worktree and branch and starts ${who} on this task in the background, asking it to open a pull request. It appears in the dock; nothing on screen changes.`;
      return item.outsideInput ? `${what} ${DOPPEL_OUTSIDE_INPUT_NOTE}` : what;
    }
  }
}

/** Said on the fix button of a card raised from outside text. */
export const doppelActionNote = (
  action: DoppelAction,
  item: Pick<DoppelItem, "outsideInput">,
): string | null => (action === "fix" && item.outsideInput ? "never started automatically" : null);

/** What to say once an action has started, when there is something to say. */
export function doppelActionStarted(action: DoppelAction): string | null {
  return action === "fix" ? "Started in the background. Use “Show the session” to watch it." : null;
}

const ACTION_ORDER: DoppelAction[] = ["start", "investigate", "fix"];

function actionAvailable(action: DoppelAction, view: DoppelView): boolean {
  // The settings in force for this project; the backend refuses by these.
  const settings = view.projectConfig?.settings ?? view.settings;
  switch (action) {
    case "start":
      return view.harness != null;
    case "investigate":
      return settings.research !== "off";
    case "fix":
      return settings.fix !== "off" && view.strongHarness != null;
  }
}

/** The one action a card recommends, and the others it still offers. The
 *  recommendation follows what is known: with a report in hand the fix is
 *  next; a risk nobody has looked into wants investigating first; anything
 *  else is a task to start. A card a look explicitly asked a stronger
 *  agent for (`recommended`) leads with that instead. Actions switched off
 *  in the config (or without a harness to run them) are not offered
 *  at all. */
export function doppelActions(
  item: Pick<DoppelItem, "kind" | "research" | "recommended">,
  view: DoppelView,
): { primary: DoppelAction | null; others: DoppelAction[] } {
  const preference: DoppelAction[] = item.research
    ? ["fix", "start", "investigate"]
    : item.kind === "risk"
      ? ["investigate", "start", "fix"]
      : ["start", "investigate", "fix"];
  // What a look itself asked a stronger agent for comes first — unless that
  // is switched off, in which case the card falls back to the rest.
  const asked = recommendedAction(item, view);
  const primary = asked ?? preference.find((a) => actionAvailable(a, view)) ?? null;
  const others = ACTION_ORDER.filter((a) => a !== primary && actionAvailable(a, view));
  return { primary, others };
}

function recommendedAction(
  item: Pick<DoppelItem, "recommended">,
  view: DoppelView,
): DoppelAction | null {
  const action =
    item.recommended === "research" ? "investigate" : item.recommended === "fix" ? "fix" : null;
  return action && actionAvailable(action, view) ? action : null;
}

/** The line a card carries when a look asked for a stronger agent while
 *  that is set to "when I click"; `null` when it did not, or when that
 *  capability is now switched off. */
export function doppelRecommendation(
  item: Pick<DoppelItem, "recommended">,
  view: DoppelView,
): string | null {
  switch (recommendedAction(item, view)) {
    case "investigate":
      return "doppel recommends investigating this";
    case "fix":
      return "doppel recommends fixing this";
    default:
      return null;
  }
}

/** The question a card asks when a look wanted it fixed and fixes wait for
 *  the user: whether to, and in one breath what happens on yes. `null` when
 *  no fix was asked for, fixes are switched off, or the user already said
 *  "Not now". */
export function doppelFixQuestion(
  item: Pick<DoppelItem, "recommended" | "fixNotNow">,
  view: DoppelView,
): string | null {
  if (item.fixNotNow || recommendedAction(item, view) !== "fix") return null;
  return `Should I fix this? ${fixConsequence(view)}`;
}

/** What a yes to a fix does, in one breath. */
function fixConsequence(view: DoppelView): string {
  const who = view.strongHarness ? kindDisplayLabel(view.strongHarness) : "An agent";
  return view.fixAsksBeforePush
    ? `${who} works on it in a new worktree and commits there. I ask again before anything is pushed.`
    : `${who} works on it in a new worktree, as a session of your own: it can push and open the pull request itself.`;
}

/** The same question under a message about something doppel follows that
 *  waits for the user and can be fixed (an issue, a dependency update, a
 *  project's updates): with several packages it names the ones the fix
 *  would update, without those the user left out. `null` when there is
 *  nothing to fix or fixes are switched off. */
export function doppelDutyFixQuestion(
  duty: DoppelDuty | undefined,
  view: DoppelView | undefined,
): string | null {
  if (!duty || !view || !doppelDutyLive(duty) || duty.nextActor !== "developer") return null;
  if (!duty.actions.includes("fix") || !actionAvailable("fix", view)) return null;
  const chosen = (duty.fixes ?? []).filter((f) => !f.leftOut).map((f) => `\`${f.package}\``);
  const ask = chosen.length > 0 ? `Should I update ${listWords(chosen)}?` : "Should I fix this?";
  return `${ask} ${fixConsequence(view)}`;
}

/** "Not now" under that question. */
export const declineDoppelFix = (slug: string, id: string) =>
  invoke("doppel_fix_not_now", { projectSlug: slug, id });

/** Whether a new card is worth interrupting for. Risks, and what sits in
 *  review, ship and operate, are; ideas, plans and loose ends only count as
 *  new on the face. */
export function doppelToastworthy(
  item: Pick<DoppelItem, "kind" | "watch" | "sourceStage">,
): boolean {
  if (item.kind === "risk") return true;
  const stage = doppelStage(item);
  return stage === "review" || stage === "ship" || stage === "operate";
}

/** What one project's view held at the last look, to tell what is new. */
export interface DoppelSnapshot {
  /** Every item id, open or closed — a restored item is not news. */
  items: Set<string>;
  /** Items already closed as done. */
  done: Set<string>;
  /** Highest thread sequence number. */
  seq: number;
}

export function doppelSnapshot(view: DoppelView): DoppelSnapshot {
  return {
    items: new Set([...view.items, ...view.closed].map((i) => i.id)),
    done: new Set(view.closed.filter((i) => i.status === "done").map((i) => i.id)),
    seq: view.thread.reduce((max, m) => Math.max(max, m.seq), 0),
  };
}

/** What arrived since `before`: new open cards that pass
 *  {@link doppelToastworthy}, doppel answering the user (a reply to something
 *  they wrote, or an investigation's report), and cards that were handled
 *  (closed as done since). A message about something doppel follows (a
 *  duty) arrives only when it is urgent. Study summaries, learned notices
 *  and health-check requests only count as unseen. */
export function doppelArrivals(
  before: DoppelSnapshot,
  view: DoppelView,
): { items: DoppelItem[]; messages: DoppelMessage[]; handled: DoppelItem[] } {
  const handled = view.closed.filter(
    (i) => i.status === "done" && before.items.has(i.id) && !before.done.has(i.id),
  );
  const items = view.items.filter(
    (i) => i.status === "open" && !before.items.has(i.id) && doppelToastworthy(i),
  );
  const messages: DoppelMessage[] = [];
  let lastSpeaker: DoppelMessage["role"] | undefined;
  for (const m of view.thread) {
    const news = m.dutyId ? m.urgent === true : m.itemId || lastSpeaker === "user";
    if (m.seq > before.seq && m.role === "doppel" && news) {
      messages.push(m);
    }
    if (m.role !== "event") lastSpeaker = m.role;
  }
  return { items, messages, handled };
}

export type DoppelToastPick =
  | { kind: "item"; slug: string; item: DoppelItem; more: number }
  | { kind: "message"; slug: string; message: DoppelMessage; about?: string };

const STAGE_URGENCY: Record<DoppelStage, number> = {
  operate: 0,
  ship: 1,
  review: 2,
  build: 3,
  plan: 4,
  ideate: 5,
};

/** Most pressing first: risks, then the stage nearest to production, the
 *  active project before others, newest first. */
function byUrgency(activeSlug: string | undefined) {
  return (
    a: { item: DoppelItem; view: DoppelView },
    b: { item: DoppelItem; view: DoppelView },
  ): number =>
    Number(b.item.kind === "risk") - Number(a.item.kind === "risk") ||
    STAGE_URGENCY[doppelStage(a.item)] - STAGE_URGENCY[doppelStage(b.item)] ||
    Number(b.view.projectSlug === activeSlug) - Number(a.view.projectSlug === activeSlug) ||
    b.item.createdAtMs - a.item.createdAtMs;
}

/** The single most important open card across every project doppel watches
 *  (switched-on ones only), with how many others are open. */
export function doppelTopCard(
  views: DoppelView[],
  activeSlug: string | undefined,
): { view: DoppelView; item: DoppelItem; others: number } | null {
  const open = views
    .filter((v) => v.enabled)
    .flatMap((view) =>
      view.items.filter((i) => i.status === "open").map((item) => ({ item, view })),
    );
  if (open.length === 0) return null;
  open.sort(byUrgency(activeSlug));
  return { ...open[0]!, others: open.length - 1 };
}

/** The one thing a toast is about: the most pressing new card, else
 *  doppel's latest answer. */
export function doppelToastPick(
  arrived: { view: DoppelView; items: DoppelItem[]; messages: DoppelMessage[] }[],
  activeSlug: string | undefined,
): DoppelToastPick | null {
  const items = arrived.flatMap((a) => a.items.map((item) => ({ item, view: a.view })));
  if (items.length > 0) {
    items.sort(byUrgency(activeSlug));
    const top = items[0]!;
    return { kind: "item", slug: top.view.projectSlug, item: top.item, more: items.length - 1 };
  }
  const messages = arrived.flatMap((a) => a.messages.map((message) => ({ message, view: a.view })));
  if (messages.length === 0) return null;
  messages.sort((a, b) => b.message.atMs - a.message.atMs);
  const { message, view } = messages[0]!;
  const about = message.itemId
    ? [...view.items, ...view.closed].find((i) => i.id === message.itemId)?.title
    : undefined;
  return { kind: "message", slug: view.projectSlug, message, about };
}

/** Run a card's action from outside the chat (the arrival toast). Resolves
 *  with what to tell the user when it did not work, else `null`. */
export async function performDoppelAction(
  action: DoppelAction,
  args: { slug: string; rootPath: string | undefined; view: DoppelView; item: DoppelItem },
): Promise<string | null> {
  switch (action) {
    case "start": {
      const harness = args.view.harness;
      if (!harness || !args.rootPath) return "no harness to start";
      try {
        await startDoppelItem({
          slug: args.slug,
          rootPath: args.rootPath,
          harness,
          item: args.item,
        });
      } catch (e) {
        // The pane was asked for; only recording the claim failed. Said, so
        // the button that ran it does not stay busy forever.
        return errorText(e, "could not record the session for this card");
      }
      return null;
    }
    case "investigate": {
      const skip = await researchDoppelItem(args.slug, args.item.id);
      return skip ? doppelSkipLabel(skip) : null;
    }
    case "fix":
      return fixDoppelItem(args.slug, args.item.id);
  }
}

function asSkip(e: unknown): DoppelRunSkip {
  return typeof e === "string" ? (e as DoppelRunSkip) : "unknown_project";
}

/** Resolves with the skip reason when the look did not start, else `null`. */
export async function runDoppelNow(
  slug: string,
  options?: { firstLook: true },
): Promise<DoppelRunSkip | null> {
  try {
    await invoke("doppel_run_now", { projectSlug: slug, ...options });
    return null;
  } catch (e) {
    return asSkip(e);
  }
}

/** Send the user's message to `slug` (or, with scope `all`, to every
 *  project, kept in `slug`'s chat). `replyTo`: the message or card they
 *  answered from its menu. Resolves once the message is stored, with its
 *  seq; what doppel made of it arrives with the next `doppel-changed`.
 *  `skip`: it was not stored; `null`: there was nothing to send. */
export async function sendToDoppel(args: {
  slug: string;
  scope: DoppelScope;
  text: string;
  replyTo?: { seq?: number; itemId?: string };
}): Promise<{ seq: number } | { skip: DoppelRunSkip } | null> {
  try {
    const sent = await invoke<{ seq: number } | null>("doppel_send", {
      projectSlug: args.slug,
      text: args.text,
      scope: args.scope,
      replyTo: args.replyTo ?? null,
    });
    return sent ?? null;
  } catch (e) {
    return { skip: asSkip(e) };
  }
}

/** The plain sentence a chat command rejected with. */
const sentence = (e: unknown, fallback: string): string =>
  typeof e === "string" && e.trim() ? e : e instanceof Error && e.message ? e.message : fallback;

/** An answer to a question about a change ("Stop watching", "Don't"). */
export async function confirmDoppelEffect(
  slug: string,
  effectId: number,
  choice: DoppelEffectChoice["choice"],
): Promise<{ effect: DoppelEffect } | { error: string }> {
  try {
    const effect = await invoke<DoppelEffect>("doppel_effect_confirm", {
      projectSlug: slug,
      effectId,
      choice,
    });
    return { effect };
  } catch (e) {
    return { error: sentence(e, "That answer could not be saved.") };
  }
}

/** Undo in a receipt's ⋯ menu. */
export async function undoDoppelEffect(
  slug: string,
  effectId: number,
): Promise<{ effect: DoppelEffect } | { error: string }> {
  try {
    const effect = await invoke<DoppelEffect>("doppel_effect_undo", {
      projectSlug: slug,
      effectId,
    });
    return { effect };
  } catch (e) {
    return { error: sentence(e, "That could not be undone.") };
  }
}

/** The page of `slug`'s chat before `beforeSeq`, oldest first. */
export async function loadDoppelThreadPage(
  slug: string,
  beforeSeq: number,
  limit = 40,
): Promise<DoppelThreadPage | null> {
  try {
    return await invoke<DoppelThreadPage>("doppel_thread_page", {
      projectSlug: slug,
      beforeSeq,
      limit,
    });
  } catch {
    return null;
  }
}

/** Send again, on a message doppel could not read. Resolves with why not,
 *  else `null`. */
export async function retryDoppelMessage(slug: string, seq: number): Promise<string | null> {
  try {
    await invoke("doppel_message_retry", { projectSlug: slug, seq });
    return null;
  } catch (e) {
    return sentence(e, "It could not be sent again.");
  }
}

/** What a leading `@` names: a project by slug or by name written without
 *  spaces. */
export function doppelMentionedProject<P extends { slug: string; name: string }>(
  token: string,
  projects: readonly P[],
): P | undefined {
  const want = token.toLowerCase();
  return projects.find(
    (p) => p.slug.toLowerCase() === want || p.name.toLowerCase().replace(/\s+/g, "-") === want,
  );
}

/** `@name` (or `@all`) at the very start of a message, before a space or
 *  the end. */
const LEADING_AT = /^\s*@(\w+(?:[.-]\w+)*)(?=\s|$)/;

/** Where a message goes: the project of the message it replies to; else
 *  every project for a leading `@all`; else the project a leading `@`
 *  names; else the active one. A name later in the text, typed or pasted,
 *  does not move it. */
export function doppelDestination(args: {
  text: string;
  reply?: { slug: string } | null;
  active: string;
  projects: readonly { slug: string; name: string }[];
}): { slug: string; scope: DoppelScope } {
  if (args.reply) return { slug: args.reply.slug, scope: "project" };
  const lead = LEADING_AT.exec(args.text)?.[1];
  if (lead) {
    const named = doppelMentionedProject(lead, args.projects);
    if (named) return { slug: named.slug, scope: "project" };
    if (lead.toLowerCase() === "all") return { slug: args.active, scope: "all" };
  }
  return { slug: args.active, scope: "project" };
}

/** A work duty's own ⋯ entries (plan 60), by the backend's action id. */
export type DoppelDutyActionId =
  | "investigate"
  | "fix"
  | "schedule"
  | "hold"
  | "copy_reply"
  | "cleanup"
  | "choose"
  | "delete_branches"
  | "show_findings"
  | "explore"
  | "samples";

/** What a message's ⋯ menu offers. Other plans add ids. */
export type DoppelMessageActionId =
  | "reply"
  | "undo"
  | "send_again"
  | "already_done"
  | "not_needed"
  | DoppelDutyActionId;

export interface DoppelMessageAction {
  id: DoppelMessageActionId;
  label: string;
  /** The change an Undo takes back. */
  effect?: DoppelEffect;
  /** The duty the entry acts on. */
  duty?: DoppelDuty;
  /** Which cleanup proposal an Open a cleanup PR starts. */
  index?: number;
  /** The package a Leave out or Include is about. */
  arg?: string;
}

/** A duty's own actions, as a message's ⋯ menu names them. `cleanup` is one
 *  entry per proposal ({@link doppelMessageActions}). */
const DUTY_ACTIONS: Record<string, { id: DoppelMessageActionId; label: string }> = {
  investigate: { id: "investigate", label: "Investigate" },
  fix: { id: "fix", label: "Fix in a worktree" },
  schedule: { id: "schedule", label: "Schedule" },
  hold: { id: "hold", label: "Hold" },
  copy_reply: { id: "copy_reply", label: "Copy draft reply" },
  delete_branches: { id: "delete_branches", label: "Delete merged branches" },
  show_findings: { id: "show_findings", label: "Show findings" },
  explore: { id: "explore", label: "Explore" },
  samples: { id: "samples", label: "Show examples" },
  done: { id: "already_done", label: "Already done" },
  drop: { id: "not_needed", label: "Not needed" },
};

/** The live duty a message is about, if it still is one. */
export function doppelMessageDuty(
  m: Pick<DoppelMessage, "dutyId">,
  duties: readonly DoppelDuty[] | undefined,
): DoppelDuty | undefined {
  if (!m.dutyId) return undefined;
  const duty = duties?.find((d) => d.id === m.dutyId);
  return duty && doppelDutyLive(duty) ? duty : undefined;
}

/** The ⋯ menu of one message: Reply on what doppel wrote (and on an event
 *  about a card), one Undo per change its line reports that can still be undone, Send again on
 *  a message doppel could not read, and on a message about a live duty the
 *  actions that duty offers (none for some kinds). */
export function doppelMessageActions(
  m: DoppelMessage,
  effects: readonly DoppelEffect[],
  ctx: {
    project: string;
    duties?: readonly DoppelDuty[];
  },
): DoppelMessageAction[] {
  const actions: DoppelMessageAction[] = [];
  if (m.role === "doppel" || (m.role === "event" && m.itemId != null)) {
    actions.push({ id: "reply", label: "Reply" });
  }
  for (const effect of effects) {
    if (effect.receiptSeq === m.seq && effect.state === "applied" && effect.undoLabel) {
      actions.push({ id: "undo", label: effect.undoLabel, effect });
    }
  }
  if (m.role === "user" && m.ingest === "failed") {
    actions.push({ id: "send_again", label: "Send again" });
  }
  const duty = doppelMessageDuty(m, ctx.duties);
  for (const how of duty?.actions ?? []) {
    if (how === "cleanup") {
      (duty?.cleanups ?? []).forEach((title, index) =>
        actions.push({ id: "cleanup", label: `Open a cleanup PR: ${title}`, duty, index }),
      );
      continue;
    }
    if (how === "choose") {
      for (const fix of duty?.fixes ?? []) {
        const label = `${fix.leftOut ? "Include" : "Leave out"}: ${fix.package}`;
        actions.push({ id: "choose", label, duty, arg: fix.package });
      }
      continue;
    }
    // Show examples needs the error it shows.
    if (how === "samples" && !(duty?.target && duty.sig)) continue;
    const action = DUTY_ACTIONS[how];
    if (action) actions.push({ ...action, duty });
  }
  return actions;
}

/** Ask the stronger agent to investigate an item (read-only). */
export async function researchDoppelItem(slug: string, id: string): Promise<DoppelRunSkip | null> {
  try {
    await invoke("doppel_research", { projectSlug: slug, id });
    return null;
  } catch (e) {
    return asSkip(e);
  }
}

/** The prompt a harness is launched with for `item`. The leading marker line
 *  is how the backend binds the resulting session to the item; it comes
 *  first because raum keeps only the first 4 KB of a submitted prompt. Keep
 *  the `doppel:<id>` spelling in sync with `raum_core::doppel::ledger::claim_marker`. */
export function doppelLaunchPrompt(
  item: Pick<DoppelItem, "id" | "title" | "prompt" | "why">,
): string {
  const body = item.prompt.trim() || item.title.trim();
  const why = item.why.trim();
  return [`(doppel:${item.id})\n`, body, why ? `\nContext: ${why}` : ""].join("\n").trim();
}

/** Launch `harness` on `item` where it is (its worktree, or the project
 *  root) and mark the item claimed. */
export async function startDoppelItem(args: {
  slug: string;
  rootPath: string;
  harness: AgentKind;
  item: DoppelItem;
}): Promise<void> {
  window.dispatchEvent(
    new CustomEvent("raum:spawn-requested", {
      detail: {
        kind: args.harness,
        projectSlug: args.slug,
        worktreeId: args.item.worktree || args.rootPath,
        initialPrompt: doppelLaunchPrompt(args.item),
        // raum records it as doppel's launch prompt, so it is not taken
        // for the developer's typing.
        promptAuthor: "doppel",
      },
    }),
  );
  await invoke("doppel_item_started", {
    projectSlug: args.slug,
    id: args.item.id,
    harness: args.harness,
    sessionId: null,
  });
}

/** What `doppel_fix` started: the background session and where it works. */
export interface DoppelFixStarted {
  sessionId: string;
  worktreePath: string;
  branch: string;
}

const errorText = (e: unknown, fallback: string): string =>
  typeof e === "string" ? e : e instanceof Error ? e.message : fallback;

/** Hand an item to the stronger agent. The backend creates a fresh worktree
 *  on a `doppel/…` branch, starts the agent there in the background with the
 *  fix prompt, in a sandbox that can commit but not push (raum pushes the
 *  commit once it has been checked), and claims the card for that session;
 *  it shows up in the dock with doppel's mark. With no agent that can be kept
 *  from pushing the card says so instead. Resolves with what went wrong,
 *  else `null`. */
export async function fixDoppelItem(slug: string, id: string): Promise<string | null> {
  try {
    await invoke<DoppelFixStarted>("doppel_fix", { projectSlug: slug, id });
  } catch (e) {
    return errorText(e, "could not start the fix");
  }
  // The worktree lists follow the backend's `worktree-branches-changed`.
  // The card's claim is fetched now, so the dock chip that shows up for the
  // session carries doppel's mark from the start.
  await refreshDoppel(slug);
  return null;
}

/** The exact prompt a fix for this card would be started with. */
export async function loadDoppelFixPrompt(
  slug: string,
  id: string,
): Promise<{ text: string } | { error: string }> {
  try {
    return { text: await invoke<string>("doppel_fix_prompt", { projectSlug: slug, id }) };
  } catch (e) {
    return { error: errorText(e, "could not load it") };
  }
}

// ── While you were away ──────────────────────────────────────────────────

/** Mirror of the backend's briefing item. */
export interface DoppelBriefItem {
  projectSlug: string;
  id: string;
  title: string;
  kind: DoppelItemKind;
  status: DoppelItemStatus;
  why?: string;
}

/** A pull request merged while the user was away. */
export interface DoppelBriefPr {
  projectSlug: string;
  number: number;
  url: string;
  title: string;
}

/** A watch in one project. A watch blind in one project says nothing about
 *  the same watch in another. */
export interface DoppelBriefWatch {
  projectSlug: string;
  watch: string;
}

/** What happened between `sinceMs` (the user left) and `untilMs`. */
export interface DoppelBriefing {
  sinceMs: number;
  untilMs: number;
  looks: number;
  /** Millionths of a US dollar; 0 when no harness reported a price. */
  costMicros: number;
  raised: DoppelBriefItem[];
  handled: DoppelBriefItem[];
  merged: DoppelBriefPr[];
  /** Watches that answered, each in its project. */
  checked: DoppelBriefWatch[];
  /** Watches that could not be read, each in its project. */
  blind: DoppelBriefWatch[];
  /** What doppel follows, project by project: what waits on the user, then
   *  failures still reported, then what was settled. */
  duties: DoppelBriefDuty[];
  /** When raum was closed in the window, oldest first. Said first. */
  closed: DoppelClosedSpan[];
}

/** A span in which raum was closed. */
export interface DoppelClosedSpan {
  fromMs: number;
  toMs: number;
}

/** One duty in the briefing. */
export interface DoppelBriefDuty {
  projectSlug: string;
  id: string;
  kind: DoppelDutyKind;
  state: DoppelDutyState;
  title: string;
  result: string | null;
  /** When it began; for a failure, since when it fails. */
  sinceMs: number;
  /** A failure still reported, itself or through the duty listed for it. */
  standing: boolean;
}

/** How long the user has to be gone for a briefing to be worth showing. */
export const DOPPEL_AWAY_MS = 30 * 60_000;

/** When the user last left the window, if the backend knows. */
export async function doppelBriefingSince(): Promise<number | null> {
  try {
    return (await invoke<number | null>("doppel_briefing_since")) ?? null;
  } catch {
    return null;
  }
}

/** What happened since `sinceMs`, in one project or (null) all of them. */
export async function fetchDoppelBriefing(
  projectSlug: string | null,
  sinceMs: number,
): Promise<DoppelBriefing | null> {
  try {
    return (
      (await invoke<DoppelBriefing | null>("doppel_briefing", { projectSlug, sinceMs })) ?? null
    );
  } catch {
    return null;
  }
}

/** Whether a return deserves a briefing: gone long enough, and not one
 *  already shown for this same absence. */
export function doppelBriefingDue(
  sinceMs: number | null,
  now: number,
  shownFor: number | null,
): boolean {
  return sinceMs != null && sinceMs > 0 && now - sinceMs >= DOPPEL_AWAY_MS && sinceMs !== shownFor;
}

const [briefing, setBriefingSignal] = createSignal<DoppelBriefing | null>(null);

/** The last briefing shown, kept so the chat can show it again. */
export const doppelBriefing = briefing;
export const setDoppelBriefing = (b: DoppelBriefing | null): void => {
  setBriefingSignal(b);
};

/** What it raised that still waits for the user. */
export const doppelBriefingOpen = (b: DoppelBriefing): DoppelBriefItem[] =>
  b.raised.filter((i) => i.status === "open");

/** Nothing raised, handled, merged or followed while the user was away: a
 *  return that gets no briefing at all. */
export const doppelBriefingQuiet = (b: DoppelBriefing): boolean =>
  b.raised.length + doppelBriefingWins(b).count + b.duties.length === 0;

/**
 * What got handled: cards closed as done (`handled` also lists cards the
 * user dismissed or that retired, which are no reward), and merged pull
 * requests that are not already one of those cards (a fix's pull request
 * merging is how its card got done).
 */
export function doppelBriefingWins(b: DoppelBriefing): {
  done: DoppelBriefItem[];
  merged: DoppelBriefPr[];
  count: number;
} {
  const done = b.handled.filter((i) => i.status === "done");
  const merged = b.merged.filter(
    (pr) =>
      !done.some(
        (i) =>
          i.projectSlug === pr.projectSlug &&
          (i.title === pr.title || (i.why ?? "").includes(`#${pr.number}`)),
      ),
  );
  return { done, merged, count: done.length + merged.length };
}

/** The briefing in one line: how long, how long raum was closed (first),
 *  what it handled, what needs you. */
export function doppelBriefingSummary(b: DoppelBriefing): string {
  const lines = doppelBriefingLines(b);
  const what =
    [lines.handled?.toLowerCase(), lines.needs, lines.followed].filter(Boolean).join(" · ") ||
    (b.raised.length > 0 ? `${b.raised.length} raised, already taken up` : "");
  const closedMs = b.closed.reduce((sum, c) => sum + Math.max(0, c.toMs - c.fromMs), 0);
  const closed = closedMs > 0 ? `raum was closed for ${doppelAge(0, closedMs)}` : null;
  return `While you were away (${lines.away}): ${[closed, what].filter(Boolean).join(" · ")}`;
}

/** When raum was closed, one sentence per span. Said only in a briefing
 *  that is shown anyway: a quiet return gets none. */
function closedLines(b: DoppelBriefing): string[] {
  return b.closed.map(
    (c) =>
      `raum was closed from ${doppelWhen(c.fromMs, b.untilMs)} to ${doppelWhen(c.toMs, b.untilMs)}; nothing was watched then.`,
  );
}

/** How the face greets a briefing: pleased when something was handled,
 *  perked up when something new waits, nothing otherwise. */
export function doppelBriefingReaction(b: DoppelBriefing): DoppelReaction | null {
  if (doppelBriefingWins(b).count > 0) return "cheer";
  if (doppelBriefingOpen(b).length > 0) return "perk";
  return null;
}

/** "$0.03", "$<0.01". */
function usd(micros: number): string {
  const dollars = micros / 1_000_000;
  return `$${dollars < 0.01 ? "<0.01" : dollars.toFixed(2)}`;
}

/** The briefing in words, reward first. Every field is `null` when there is
 *  nothing to say about it. A watch counts as checked when it answered in a
 *  project where it was not blind; what could not be seen is said per
 *  project ("CI on shop"), unless only one project is involved. What doppel
 *  follows is under its project (`byProject`), counted in `followed`: one
 *  line per duty, and a project's failures together in one sentence. */
export function doppelBriefingLines(
  b: DoppelBriefing,
  projectName: (slug: string) => string = (slug) => slug,
): {
  away: string;
  handled: string | null;
  needs: string | null;
  followed: string | null;
  byProject: { projectSlug: string; lines: string[] }[];
  checked: string | null;
  blind: string | null;
  cost: string | null;
  /** When raum was closed: one sentence per span, said first. */
  closed: string[];
} {
  const away = doppelAge(b.sinceMs, b.untilMs);
  const done = doppelBriefingWins(b).count;
  const open = doppelBriefingOpen(b).length;
  const blindIn = (w: DoppelBriefWatch) =>
    b.blind.some((x) => x.projectSlug === w.projectSlug && x.watch === w.watch);
  const checked = [...new Set(b.checked.filter((w) => !blindIn(w)).map((w) => w.watch))];
  const checkedLine =
    checked.length > 0 ? `Checked ${listWords(inWatchOrder(checked).map(doppelWatchShort))}` : null;
  const projects = new Set([...b.checked, ...b.blind].map((w) => w.projectSlug));
  const looks = b.looks > 0 ? `${b.looks} ${b.looks === 1 ? "look" : "looks"}` : null;
  const cost = b.costMicros > 0 ? usd(b.costMicros) : null;
  const byProject: { projectSlug: string; lines: string[] }[] = [];
  for (const d of b.duties) {
    let group = byProject.find((g) => g.projectSlug === d.projectSlug);
    if (!group) {
      group = { projectSlug: d.projectSlug, lines: [] };
      byProject.push(group);
    }
    if (!d.standing) {
      group.lines.push(briefDutyLine(d, b.untilMs));
      continue;
    }
    // A project's failures are said together, where the first one stands.
    const failures = b.duties.filter((x) => x.standing && x.projectSlug === d.projectSlug);
    if (failures[0] === d) {
      group.lines.push(
        failures.length === 1 ? briefDutyLine(d, b.untilMs) : failuresLine(failures, b.untilMs),
      );
    }
  }
  const settled = b.duties.filter((d) => d.state === "done").length;
  const failing = b.duties.filter((d) => d.standing).length;
  const waiting = b.duties.length - settled - failing;
  const followed = [
    settled > 0 ? `${settled} settled` : null,
    waiting > 0 ? `${waiting} ${waiting === 1 ? "waits" : "wait"} on you` : null,
    failing > 0 ? `${failing} still failing` : null,
  ].filter(Boolean);
  return {
    away: away === "now" ? "a moment" : away,
    handled: done > 0 ? `Handled ${done}` : null,
    needs: open > 0 ? `${open} new ${open === 1 ? "needs" : "need"} you` : null,
    followed: followed.length > 0 ? followed.join(" · ") : null,
    byProject,
    checked: checkedLine,
    blind:
      b.blind.length > 0
        ? `Could not see ${blindWords(b.blind, projects.size > 1, projectName)}`
        : null,
    cost: looks || cost ? [looks, cost].filter(Boolean).join(" · ") : null,
    closed: closedLines(b),
  };
}

/** A duty in the briefing: a failure with since when ("CI on main is
 *  failing, since 3h"), anything else with what became of it. */
function briefDutyLine(d: DoppelBriefDuty, until: number): string {
  if (d.standing) return `${d.title}, since ${doppelAge(d.sinceMs, until)}`;
  const result = d.result ?? (d.state === "done" ? "done" : "waiting on you");
  return `${d.title}: ${result}`;
}

/** `high severity vulnerability in \`tar\`: …` (a security alert as its
 *  watch words it) or `High alert in tar (GHSA-…)` (the update followed for
 *  it): the severity and the package. */
const ALERT_TITLE = /^(critical|high)(?: severity vulnerability in `([^`]+)`| alert in ([^\s(]+))/i;
/** "workflow \`Test\` is failing on \`main\`": the workflow and where. */
const WORKFLOW_TITLE = /^workflow `([^`]+)` is failing on (.+)$/;
/** Packages named in a sentence before the rest are counted. */
const MAX_NAMED_PACKAGES = 3;

/** Several failures of one project in a sentence that names each: security
 *  alerts counted by severity with their packages, workflows failing in the
 *  same place together, anything else by its title. Ends with since when,
 *  or since when the oldest fails. */
function failuresLine(failures: DoppelBriefDuty[], until: number): string {
  const alerts = { critical: 0, high: 0, packages: [] as string[] };
  const workflows = new Map<string, string[]>();
  const parts: string[] = [];
  for (const d of failures) {
    const alert = ALERT_TITLE.exec(d.title);
    const workflow = WORKFLOW_TITLE.exec(d.title);
    if (alert) {
      alerts[alert[1]!.toLowerCase() === "critical" ? "critical" : "high"] += 1;
      const pkg = alert[2] ?? alert[3]!;
      if (!alerts.packages.includes(pkg)) alerts.packages.push(pkg);
    } else if (workflow) {
      workflows.set(workflow[2]!, [...(workflows.get(workflow[2]!) ?? []), workflow[1]!]);
    } else {
      parts.push(d.title);
    }
  }
  for (const [where, names] of workflows) {
    const quoted = listWords(names.map((n) => `\`${n}\``));
    parts.unshift(`${names.length === 1 ? "workflow" : "workflows"} ${quoted} on ${where}`);
  }
  if (alerts.packages.length > 0) {
    const severities = [
      alerts.critical > 0 ? `${alerts.critical} critical` : null,
      alerts.high > 0 ? `${alerts.high} high` : null,
    ].filter((x): x is string => x != null);
    const named = alerts.packages.slice(0, MAX_NAMED_PACKAGES).map((n) => `\`${n}\``);
    const more = alerts.packages.length - named.length;
    if (more > 0) named.push(count(more, "more package", "more packages"));
    const total = alerts.critical + alerts.high;
    parts.push(
      `${listWords(severities)} security ${total === 1 ? "alert" : "alerts"} in ${listWords(named)}`,
    );
  }
  const ages = failures.map((d) => doppelAge(d.sinceMs, until));
  const oldest = doppelAge(Math.min(...failures.map((d) => d.sinceMs)), until);
  const since = ages.every((a) => a === oldest) ? `since ${oldest}` : `the oldest since ${oldest}`;
  return `Still failing, ${since}: ${parts.join("; ")}.`;
}

/**
 * Bring the session working on `item` forward. Sessions doppel dispatches
 * run in the background; this is the "show me" for them. Looks for a pane
 * that already holds the session (restoring it from the dock if it is
 * minimized) and otherwise places the session in the grid for the first
 * time. Returns `false` when the session is gone.
 */
export function showDoppelSession(slug: string, item: DoppelItem): boolean {
  const sessionId = item.claimedBy;
  if (!sessionId) return false;
  const existing = Object.values(runtimeLayoutStore.panes).find((pane) =>
    pane.tabs.some((tab) => tab.sessionId === sessionId),
  );
  if (existing) {
    if (isPaneMinimized(existing.id)) restorePane(existing.id);
    setFocusedPaneId(existing.id);
    // The pane is in the grid: leave doppel's space to show it.
    closeDoppelInbox();
    return true;
  }
  const record = terminalStore.byId[sessionId];
  if (!record || record.dead) return false;
  const worktreeId = record.worktree_id ?? undefined;
  const paneId = adoptOrphanSession({
    sessionId,
    kind: record.kind,
    projectSlug: slug,
    worktreeId,
  });
  activateView({
    projectSlug: slug,
    scope: worktreeId ? { mode: "worktree", path: worktreeId } : undefined,
    cellId: paneId,
    source: "dock",
  });
  return true;
}

/** What a fix's pull request is at, in a few words. */
export function doppelPrStatus(pr: DoppelPr): string {
  if (pr.state === "merged") return "merged";
  if (pr.state === "closed") return "closed without merging";
  switch (pr.checks) {
    case "green":
      return "checks passing";
    case "red":
      return "checks failing";
    case "pending":
      return "checks running";
    default:
      return "no checks";
  }
}

/** "a, b and c". */
function listWords(words: string[]): string {
  if (words.length <= 1) return words.join("");
  return `${words.slice(0, -1).join(", ")} and ${words[words.length - 1]}`;
}

/** Blind watches in words: "CI and audits", or per project ("CI on shop,
 *  issues on raum") when `named`. */
function blindWords(
  blind: DoppelBriefWatch[],
  named: boolean,
  projectName: (slug: string) => string,
): string {
  if (!named) {
    const watches = [...new Set(blind.map((w) => w.watch))];
    return listWords(inWatchOrder(watches).map(doppelWatchShort));
  }
  const bySlug = new Map<string, string[]>();
  for (const w of blind) bySlug.set(w.projectSlug, [...(bySlug.get(w.projectSlug) ?? []), w.watch]);
  return [...bySlug]
    .map(([slug, watches]) => ({ name: projectName(slug), watches }))
    .sort((a, b) => a.name.localeCompare(b.name))
    .map(
      ({ name, watches }) =>
        `${listWords(inWatchOrder([...new Set(watches)]).map(doppelWatchShort))} on ${name}`,
    )
    .join(", ");
}

/** Watch ids in the order the watches are listed, unknown ones last. */
function inWatchOrder(ids: string[]): string[] {
  const rank = (id: string) => {
    const i = DOPPEL_WATCHES.findIndex((w) => w.id === id);
    return i === -1 ? DOPPEL_WATCHES.length : i;
  };
  return [...ids].sort((a, b) => rank(a) - rank(b) || a.localeCompare(b));
}

/**
 * The honest empty state: what "nothing needs you" actually covers. The
 * first line names the watches that answered and when the newest did; the
 * second, when there is one, what could not be seen and why, grouped by
 * reason. Each project is judged on its own: a watch that could not be read
 * there is not counted as checked there, however recently it last answered,
 * and it says nothing about the same watch in another project. With more
 * than one project, each watch that could not be seen names its project.
 * While a failure doppel follows is still reported (a standing duty, also
 * one another duty stands in for), the line is "Not all clear", never "All
 * clear".
 */
export function doppelReceipt(
  views: (Pick<DoppelView, "projectSlug" | "checkedAtMs" | "blind"> & {
    duties?: readonly DoppelDuty[];
  })[],
  now: number,
  projectName: (slug: string) => string = (slug) => slug,
): { line: string; blind: string | null } {
  const checked = new Map<string, number>();
  for (const view of views) {
    for (const [watch, at] of Object.entries(view.checkedAtMs)) {
      if (watch in view.blind || !(at > 0)) continue;
      checked.set(watch, Math.max(at, checked.get(watch) ?? 0));
    }
  }
  const named = new Set(views.map((v) => v.projectSlug)).size > 1;
  const byReason = new Map<string, string[]>();
  const ordered = [...views].sort((a, b) =>
    projectName(a.projectSlug).localeCompare(projectName(b.projectSlug)),
  );
  for (const view of ordered) {
    for (const watch of inWatchOrder(Object.keys(view.blind))) {
      const reason = view.blind[watch]!;
      const label = named
        ? `${doppelWatchShort(watch)} on ${projectName(view.projectSlug)}`
        : doppelWatchShort(watch);
      const labels = byReason.get(reason) ?? [];
      if (!labels.includes(label)) byReason.set(reason, [...labels, label]);
    }
  }
  const blindLine =
    byReason.size > 0
      ? `Could not see: ${[...byReason].map(([reason, w]) => `${listWords(w)} (${reason})`).join("; ")}`
      : null;
  const failing = views.flatMap((v) => standingDuties(v.duties));
  if (failing.length === 1) {
    const f = failing[0]!;
    const checkedAgo = doppelAge(f.checkedAtMs, now);
    return {
      line: `Not all clear · ${f.title} since ${doppelAge(f.sinceMs, now)}, checked ${checkedAgo === "now" ? "just now" : `${checkedAgo} ago`}`,
      blind: blindLine,
    };
  }
  if (failing.length > 1) {
    return { line: `Not all clear · ${failing.length} failures open`, blind: blindLine };
  }
  if (checked.size === 0) {
    return {
      line: blindLine
        ? "Nothing checked yet"
        : "Nothing yet — first check after the next heartbeat",
      blind: blindLine,
    };
  }
  const newest = Math.max(...checked.values());
  const age = doppelAge(newest, now);
  const labels = listWords(inWatchOrder([...checked.keys()]).map(doppelWatchShort));
  return {
    line: `All clear · checked ${labels} ${age === "now" ? "just now" : `${age} ago`}`,
    blind: blindLine,
  };
}

/** `4m`, `2h`, `3d` — compact age. */
export function doppelAge(atMs: number, now: number): string {
  const secs = Math.max(0, Math.floor((now - atMs) / 1000));
  if (secs < 60) return "now";
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h`;
  return `${Math.floor(hrs / 24)}d`;
}

// ── What it knows ────────────────────────────────────────────────────────

const NOT_STUDIED: DoppelHydration = {
  state: "pending",
  startedAtMs: 0,
  finishedAtMs: 0,
  sessionsRead: 0,
  filesRead: 0,
};

/** How far doppel got in getting to know the project; an older backend that
 *  does not say counts as not yet. */
export const doppelHydration = (knowledge: Pick<DoppelKnowledge, "hydration">): DoppelHydration =>
  knowledge.hydration ?? NOT_STUDIED;

const HYDRATION_PHASE: Record<DoppelHydrationPhase, string> = {
  files: "reading its files",
  chats: "reading its chats",
};

/** A backend reason as a clause that can sit inside a sentence. */
const clause = (reason: string | undefined): string | null =>
  reason?.trim().replace(/[\s.]+$/, "") || null;

const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/**
 * One quiet sentence on doppel getting to know the project, for "What it
 * knows": not yet, waiting (and why), reading what right now, when it last
 * did and how much it read, or that it could not and will try again.
 */
export function doppelHydrationLine(
  knowledge: Pick<DoppelKnowledge, "hydration">,
  now: number,
): string {
  const h = doppelHydration(knowledge);
  const why = clause(h.reason);
  switch (h.state) {
    case "waiting":
      return why ? `Waiting to study this project — ${why}.` : "Waiting to study this project.";
    case "running": {
      const doing = h.phase ? HYDRATION_PHASE[h.phase] : undefined;
      return doing ? `Studying this project — ${doing}…` : "Studying this project…";
    }
    case "done": {
      const at = h.finishedAtMs || h.startedAtMs;
      const age = doppelAge(at, now);
      const when = at > 0 ? `Studied ${age === "now" ? "just now" : `${age} ago`}` : "Studied";
      return [
        when,
        count(h.sessionsRead, "chat", "chats"),
        count(h.filesRead, "file", "files"),
        why,
      ]
        .filter(Boolean)
        .join(" · ");
    }
    case "failed":
      return why
        ? `Could not study this project — ${why}. It will try again.`
        : "Could not study this project. It will try again.";
    default:
      return "It has not studied this project yet.";
  }
}

/**
 * What the chat says while doppel gets to know the project: what it
 * is reading, or why it waits. `null` when it is not at it. An older backend
 * only reports the `studying` activity, whose detail stands in for the phase.
 */
export function doppelGettingToKnow(
  view: Pick<DoppelView, "knowledge" | "activity" | "running" | "researching">,
): string | null {
  const h = doppelHydration(view.knowledge);
  if (h.state === "waiting") {
    const why = clause(h.reason);
    return why
      ? `Waiting to get to know this project — ${why}.`
      : "Waiting to get to know this project.";
  }
  const studying = doppelActivities(view).find((a) => a.kind === "studying");
  if (h.state !== "running" && !(h.state === "pending" && studying)) return null;
  const doing = (h.phase ? HYDRATION_PHASE[h.phase] : undefined) ?? studying?.detail?.trim();
  return doing ? `Getting to know this project — ${doing}…` : "Getting to know this project…";
}

/** The topics of what doppel knows, in the order "What it knows" lists them,
 *  with their labels. Any other topic follows, notes last. */
export const DOPPEL_FACT_TOPICS: { topic: string; label: string }[] = [
  { topic: "purpose", label: "What it is" },
  { topic: "stack", label: "Stack" },
  { topic: "convention", label: "Conventions" },
  { topic: "command", label: "Commands" },
  { topic: "state", label: "Where things stand" },
  { topic: "history", label: "History" },
  { topic: "deploy", label: "Deployment" },
  { topic: "service", label: "Services" },
  { topic: "url", label: "URLs" },
  { topic: "environment", label: "Environments" },
  { topic: "variable", label: "Variables it needs" },
];

/** A group of facts under one topic. */
export interface DoppelFactGroup {
  topic: string;
  label: string;
  facts: DoppelFact[];
}

/** A topic the list does not name, as a label: `ci` → `Ci`, `on_call` → `On call`. */
const topicLabel = (topic: string): string => {
  const words = topic.replace(/[_-]+/g, " ").trim();
  return words ? words[0]!.toUpperCase() + words.slice(1) : "Notes";
};

/**
 * Facts grouped by topic: the topics of {@link DOPPEL_FACT_TOPICS} in their
 * order, then any other topic alphabetically, notes last. Within a group the
 * facts keep the order they were learned in.
 */
export function doppelFactGroups(facts: DoppelFact[]): DoppelFactGroup[] {
  const byTopic = new Map<string, DoppelFact[]>();
  for (const fact of facts) {
    const topic = fact.topic.trim().toLowerCase() || "note";
    const group = byTopic.get(topic);
    if (group) group.push(fact);
    else byTopic.set(topic, [fact]);
  }
  const rank = (topic: string) => {
    const i = DOPPEL_FACT_TOPICS.findIndex((t) => t.topic === topic);
    if (i !== -1) return i;
    return topic === "note" ? DOPPEL_FACT_TOPICS.length + 1 : DOPPEL_FACT_TOPICS.length;
  };
  return [...byTopic.keys()]
    .sort((a, b) => rank(a) - rank(b) || a.localeCompare(b))
    .map((topic) => ({
      topic,
      label:
        topic === "note"
          ? "Notes"
          : (DOPPEL_FACT_TOPICS.find((t) => t.topic === topic)?.label ?? topicLabel(topic)),
      facts: byTopic.get(topic)!,
    }));
}

const isThinking = (view: DoppelView) => doppelActivities(view).length > 0;

/** What the face shows for one project. Something new always wins: the
 *  perked-up state must not disappear just because doppel is also busy. A
 *  watch or routine from the repository waiting for the user's OK counts as
 *  new until it is answered: it never runs before. A project file can switch
 *  doppel off or pause it for this project alone. */
export function doppelPresence(view: DoppelView | undefined): DoppelPresence {
  if (!view || !view.enabled || view.projectConfig?.enabled === false) return "off";
  if (view.unseen > 0 || doppelConsentRequests(view).length > 0) return "attention";
  if (isThinking(view)) return "thinking";
  if (view.paused || view.projectConfig?.paused) return "paused";
  return "idle";
}

/** The one card that needs the user, when exactly one does: an open card
 *  and nothing else waiting for an answer (a health check to allow, a
 *  repository watch to consent to, a permission doppel asks for). */
function onlyCard(view: DoppelView): DoppelItem | undefined {
  const open = view.items.filter((i) => i.status === "open");
  const asks =
    (view.checkQuestion ? 1 : 0) +
    (view.textApprovals?.length ?? 0) +
    doppelConsentRequests(view).length +
    view.permissionOffers.length;
  return open.length === 1 && asks === 0 ? open[0] : undefined;
}

/** `withActivity: false` leaves out what doppel is doing, for a surface that
 *  says that on its own line. */
function statusLine(
  view: DoppelView,
  headline: boolean,
  withActivity = true,
): { text: string; titled: boolean } {
  if (!view.enabled) return { text: "off", titled: false };
  const activity = withActivity ? doppelActivity(view) : null;
  const busy = activity ? doppelActivityPhrase(activity) : null;
  // More than one new thing (a card and a reply, say) stays a count, so the
  // title never stands in for something else that arrived.
  const title = headline && view.unseen <= 1 ? onlyCard(view)?.title : undefined;
  const news = view.unseen > 0 ? (title ?? `${view.unseen} new`) : null;
  const lead = news ?? (busy ? title : undefined);
  if (lead || busy) {
    return { text: [lead, busy].filter(Boolean).join(" · "), titled: lead === title && !!title };
  }
  if (view.paused) return { text: "paused here", titled: false };
  if (title) return { text: title, titled: true };
  const failing = standingDuties(view.duties);
  if (failing.length === 1) return { text: failing[0]!.title, titled: true };
  if (failing.length > 1) return { text: `${failing.length} failing`, titled: false };
  if (view.items.length > 0) return { text: `${view.items.length} open`, titled: false };
  return { text: "all quiet", titled: false };
}

/** The few words about one project. With `headline`, a single card that
 *  needs the user is named by its title instead of being counted. */
export function doppelStatusLine(view: DoppelView, opts: { headline?: boolean } = {}): string {
  return statusLine(view, opts.headline ?? false).text;
}

/** doppel is one thing to the user, however many projects it watches: the
 *  face and its few words speak for all of them, led by the active one.
 *  `activity` is the one thing it is doing across projects, for the face's
 *  posture. */
export function doppelOverview(
  views: DoppelView[],
  activeSlug: string | undefined,
): {
  presence: DoppelPresence;
  line: string;
  unseen: number;
  activity: DoppelActivityAt | null;
} {
  const active = views.find((v) => v.projectSlug === activeSlug);
  if (views.every((v) => !v.enabled)) {
    return { presence: "off", line: "off", unseen: 0, activity: null };
  }
  const activity = topActivity(views, activeSlug);
  const others = views.filter((v) => v.projectSlug !== activeSlug);
  const elsewhere = others.reduce((n, v) => n + v.unseen, 0);
  const presences = views.map(doppelPresence);
  const presence: DoppelPresence = presences.includes("attention")
    ? "attention"
    : presences.includes("thinking")
      ? "thinking"
      : active
        ? doppelPresence(active)
        : "idle";
  const here = active ? statusLine(active, true, true) : { text: "all quiet", titled: false };
  const parts = [here.text];
  if (elsewhere > 0) parts.push(`${elsewhere} new in other projects`);
  // What the repository asks to run blocks until answered: always said.
  const waiting = views.filter((v) => v.enabled).flatMap(doppelConsentRequests).length;
  if (waiting > 0) parts.push(`${waiting} waiting for your OK`);
  // Stepping aside is a choice doppel made for the user; say it where they
  // look, not only under the message box.
  const holding = [...(active ? [active] : []), ...others].find(
    (v) => v.enabled && !v.paused && v.backingOff,
  );
  const spent = views.find((v) => v.enabled && v.budgetSpent);
  if (spent) {
    parts.push("holding back (today's budget is spent)");
  } else if (holding) {
    const pct = holding.planUsedPercent;
    parts.push(`holding back (plan ${pct == null ? "nearly used" : `${pct}% used`})`);
  }
  // What it cannot see matters less than a card or holding back: only said
  // when neither is.
  const blind = active?.enabled && !active.paused ? Object.keys(active.blind).length : 0;
  if (blind > 0 && !here.titled && !holding && !spent) {
    parts.push(`can't see ${blind} ${blind === 1 ? "check" : "checks"}`);
  }
  return {
    presence,
    line: parts.join(" · "),
    unseen: (active?.unseen ?? 0) + elsewhere,
    activity,
  };
}

/** Unsent text per project, so closing the chat (Esc, a click outside)
 *  does not throw away a half-written message. */
const drafts = new Map<string, string>();
export const doppelDraft = (slug: string): string => drafts.get(slug) ?? "";
export function setDoppelDraft(slug: string, text: string): void {
  if (text) drafts.set(slug, text);
  else drafts.delete(slug);
}

/** Split text into plain and `code` runs, for messages written with
 *  backticks. No other markdown is interpreted. */
export function doppelInline(text: string): { code: boolean; text: string }[] {
  return text
    .split("`")
    .map((part, i) => ({ code: i % 2 === 1, text: part }))
    .filter((run) => run.text !== "");
}

/** An `http(s)` URL inside an evidence line, if there is one. */
export function doppelEvidenceUrl(evidence: string): string | null {
  return /https?:\/\/[^\s)>\]]+/.exec(evidence)?.[0] ?? null;
}

function compactTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1000) return `${Math.round(n / 1000)}k`;
  return String(n);
}

const dollars = (usd: number): string => `$${usd > 0 && usd < 0.01 ? "<0.01" : usd.toFixed(2)}`;

/**
 * What everyone switching doppel on has to know about its cost. Said where
 * it is switched on (the off screen, Settings, onboarding) and once in the
 * chat to someone who switched it on without seeing it there.
 */
export const DOPPEL_USAGE_DISCLAIMER =
  "doppel works in the background and uses your harness plan or API credit while it does. There are no estimates yet of how much, so watch your usage closely, and set a budget in Settings → doppel.";

/** A percent of a plan window, as small as doppel's part of one can be. */
const percentOf = (p: number): string =>
  p === 0 ? "0%" : p < 0.1 ? "<0.1%" : p < 10 ? `${+p.toFixed(1)}%` : `${Math.round(p)}%`;

/**
 * What doppel used, in the terms its budget is set in: the day's dollars
 * against a dollar budget; on a subscription its part of the plan window it
 * paces itself against; otherwise dollars where a harness prices its runs,
 * and tokens only when nothing else is known.
 */
export function doppelUsage(view: DoppelView): string {
  const spent = Math.max(view.spentTodayUsd, view.costTodayUsd ?? 0);
  if (view.dailyBudgetCents > 0) {
    return `${dollars(spent)} of $${(view.dailyBudgetCents / 100).toFixed(2)} today`;
  }
  const share = view.planShare;
  if (share) {
    return share.doppelPercent == null
      ? `${share.label} plan ${percentOf(share.usedPercent)} used`
      : `${percentOf(share.doppelPercent)} of your ${share.label} plan`;
  }
  if (spent > 0) return `${dollars(spent)} today`;
  if (view.planUsedPercent != null) return `plan ${view.planUsedPercent}% used`;
  const tokens = view.tokensToday + view.strongTokensToday + view.dispatchedTokensToday;
  return tokens > 0 ? `${compactTokens(tokens)} tokens today` : "no usage yet today";
}

/** The bar under the message box. Against a dollar budget it fills with the
 *  day's spend; on a plan it is the plan window, filled with everyone's use,
 *  doppel's part of it drawn on top, and a tick where doppel steps aside.
 *  `null` when neither is known. */
export interface DoppelUsageMeter {
  /** doppel's part of the bar, 0–100. */
  percent: number;
  /** How full the plan window is, 0–100; `null` against a dollar budget. */
  window: number | null;
  /** Where doppel steps aside in the plan window, 0–100. */
  ceiling: number | null;
  level: "ok" | "warn" | "over";
}

const clampPercent = (p: number): number => Math.round(Math.min(100, Math.max(0, p)));

export function doppelUsageMeter(view: DoppelView): DoppelUsageMeter | null {
  const level =
    view.budgetSpent || view.pace === "spent"
      ? "over"
      : view.backingOff || view.pace === "low"
        ? "warn"
        : "ok";
  if (view.dailyBudgetCents > 0) {
    const spent = Math.max(view.spentTodayUsd, view.costTodayUsd ?? 0);
    const percent = clampPercent((spent / (view.dailyBudgetCents / 100)) * 100);
    return { percent, window: null, ceiling: null, level };
  }
  const window = view.planShare?.usedPercent ?? view.planUsedPercent;
  if (window == null) return null;
  return {
    // Never rounded away: a sliver says doppel used some.
    percent: Math.min(100, Math.max(0, view.planShare?.doppelPercent ?? 0)),
    window: clampPercent(window),
    ceiling: view.planCeilingPercent > 0 ? clampPercent(view.planCeilingPercent) : null,
    level,
  };
}

/** What doppel cost and what came of it over the last 7 days, for one
 *  project or summed over every visible one (backend `DoppelWeek`,
 *  `doppel_week`). Counted by code from each project's day tally. */
export interface DoppelWeek {
  /** Midnight UTC of the first day counted. */
  sinceMs: number;
  /** Days counted: 7, fewer when doppel has not run that long, 0 never. */
  days: number;
  /** Reported and estimated runs, and the sessions it started, in
   *  millionths of a dollar. */
  costMicros: number;
  /** How much of `costMicros` is estimated from tokens and list prices. */
  estimatedMicros: number;
  /** Runs neither reported nor estimated (not in `costMicros`). */
  unpricedRuns: number;
  looks: number;
  /** Looks that changed nothing. */
  emptyLooks: number;
  failedRuns: number;
  cards: number;
  closedByDoppel: number;
  investigations: number;
  fixesStarted: number;
  prsMerged: number;
  /** What doppel reported, by how the developer took it in those days. */
  acted: number;
  turnedDown: number;
  wrong: number;
  inputTokens: number;
  outputTokens: number;
  /** What came of the work doppel was given; absent from an older backend. */
  results?: DoppelWeekResults;
  /** How long raum was closed in those days while doppel was on: nothing
   *  was observed then. */
  unobservedMs?: number;
}

/** What came of the work doppel was given over the week (backend
 *  `tally::Results`), counted from its attempts' receipts. */
export interface DoppelWeekResults {
  /** Occurrences an accepted responsibility or outcome asked doppel for:
   *  no rate without them. */
  eligible: number;
  /** Of those, done and verified before anyone asked, not taken back. */
  unasked: number;
  /** Results doppel got on its own and code verified, not taken back. */
  verified: number;
  /** Where the owner asked for it themselves, declined it or took it over. */
  steppedIn: number;
  /** Questions the owner said were unnecessary. Never from silence. */
  unnecessary: number;
  /** Results the owner said were wrong. */
  corrected: number;
  /** Merges doppel made by itself that were reverted. */
  reverted: number;
  /** The jobs these rest on. */
  links: DoppelWeekLink[];
}

/** What a count in the week's results rests on (backend `tally::LinkKind`). */
export type DoppelWeekLinkKind =
  | "unasked"
  | "stepped_in"
  | "corrected"
  | "reverted"
  | "unnecessary";

/** One job a count rests on (backend `tally::ResultLink`). */
export interface DoppelWeekLink {
  attemptId?: number;
  projectSlug: string;
  kind: DoppelWeekLinkKind;
  /** The card's, duty's or pull request's title; absent when doppel no
   *  longer keeps it. */
  title?: string;
  url?: string;
}

/** The last 7 days of one project (`projectSlug`), or of every visible one
 *  (`null`). `null` when it cannot be read. */
export async function fetchDoppelWeek(projectSlug: string | null): Promise<DoppelWeek | null> {
  try {
    return (await invoke<DoppelWeek | null>("doppel_week", { projectSlug })) ?? null;
  } catch {
    return null;
  }
}

const WEEKDAY_NAMES = [
  "Sunday",
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
];

const counted = (n: number, one: string, many: string): string => `${n} ${n === 1 ? one : many}`;

/** Whether anything at all ran in the week. */
function weekRan(w: DoppelWeek): boolean {
  return (
    w.days > 0 &&
    (w.looks > 0 ||
      w.investigations > 0 ||
      w.failedRuns > 0 ||
      w.costMicros > 0 ||
      w.unpricedRuns > 0 ||
      w.inputTokens + w.outputTokens > 0)
  );
}

/** "Last 7 days", "Since Wednesday" or "Today": the days the tally knows
 *  (UTC days, like the tally). */
function weekSpan(w: DoppelWeek): string {
  if (w.days >= 7) return "Last 7 days";
  if (w.days <= 1) return "Today";
  return `Since ${WEEKDAY_NAMES[new Date(w.sinceMs).getUTCDay()]}`;
}

/** "$1.24 (about $0.30 of it estimated)"; "cost not reported" when no run
 *  was priced at all. */
function weekCost(w: DoppelWeek): string {
  if (w.costMicros === 0 && w.unpricedRuns > 0) return "cost not reported";
  const usd = w.costMicros / 1e6;
  const notes: string[] = [];
  if (w.estimatedMicros > 0 && w.estimatedMicros >= w.costMicros) notes.push("estimated");
  else if (w.estimatedMicros > 0)
    notes.push(`about ${dollars(w.estimatedMicros / 1e6)} of it estimated`);
  if (w.unpricedRuns > 0) notes.push(`${counted(w.unpricedRuns, "run", "runs")} not priced`);
  return notes.length > 0 ? `${dollars(usd)} (${notes.join(", ")})` : dollars(usd);
}

/** "4 cards: 2 acted on, 1 turned down"; how they were taken alone when no
 *  card was added in those days; `null` when there is neither. */
function weekCards(w: DoppelWeek): string | null {
  const taken = [
    w.acted > 0 ? `${w.acted} acted on` : null,
    w.turnedDown > 0 ? `${w.turnedDown} turned down` : null,
    w.wrong > 0 ? `${w.wrong} marked wrong` : null,
  ].filter((p): p is string => p !== null);
  if (w.cards === 0) return taken.length > 0 ? taken.join(", ") : null;
  const cards = counted(w.cards, "card", "cards");
  return taken.length > 0 ? `${cards}: ${taken.join(", ")}` : cards;
}

/** "1 fix started, 1 merged"; "1 fix merged" when none was started in
 *  those days. */
function weekFixes(w: DoppelWeek): string | null {
  if (w.fixesStarted > 0) {
    const started = `${counted(w.fixesStarted, "fix", "fixes")} started`;
    return w.prsMerged > 0 ? `${started}, ${w.prsMerged} merged` : started;
  }
  return w.prsMerged > 0 ? `${counted(w.prsMerged, "fix", "fixes")} merged` : null;
}

/**
 * One project's last 7 days in one line: what doppel cost and what came of
 * it. `Last 7 days: $1.24 (about $0.30 of it estimated) · 61 looks, 48 found
 * nothing · 4 cards: 2 acted on, 1 turned down · 1 investigation · 1 fix
 * started, 1 merged`. Parts that are zero are left out, except the looks.
 */
export function doppelWeekLine(w: DoppelWeek): string {
  if (!weekRan(w)) return "Nothing ran in the last 7 days.";
  const looks = counted(w.looks, "look", "looks");
  const parts = [
    weekCost(w),
    w.emptyLooks > 0 ? `${looks}, ${w.emptyLooks} found nothing` : looks,
    weekCards(w),
    w.investigations > 0 ? counted(w.investigations, "investigation", "investigations") : null,
    weekFixes(w),
  ].filter((p): p is string => p !== null);
  return `${weekSpan(w)}: ${parts.join(" · ")}`;
}

/** Every project's last 7 days in one short line, under the budget:
 *  `Last 7 days, all projects: $3.10 · 9 cards: 5 acted on`. */
export function doppelWeekTotalLine(w: DoppelWeek): string {
  if (!weekRan(w)) return "Nothing ran in the last 7 days.";
  const parts = [weekCost(w), weekCards(w)].filter((p): p is string => p !== null);
  return `${weekSpan(w)}, all projects: ${parts.join(" · ")}`;
}

const PACE_RANK: Record<DoppelPace, number> = { full: 0, saving: 1, low: 2, spent: 3 };

/** A spent budget, or a plan used up to its ceiling, holds doppel back
 *  whatever the pace says. */
const paceOf = (view: DoppelView): DoppelPace =>
  view.budgetSpent || view.backingOff ? "spent" : view.pace;

/** How doppel paces itself with what is left, for the tooltip. */
function paceSentence(view: DoppelView): string | null {
  if (view.budgetSpent) return "Holding back: today's budget is spent.";
  if (view.backingOff) return "Holding back: the plan is nearly used.";
  if (view.pace === "low") return "Only what is urgent: little budget left.";
  if (view.pace === "saving") return "Going easy: half the budget is used.";
  return null;
}

/** What the bar and its words stand for, said on hover. */
function usageDetail(view: DoppelView): string {
  const spent = Math.max(view.spentTodayUsd, view.costTodayUsd ?? 0);
  const share = view.planShare;
  const parts: string[] = [];
  if (view.dailyBudgetCents > 0) {
    parts.push(
      `doppel and the sessions it started cost ${dollars(spent)} in the last 24 hours, of a $${(view.dailyBudgetCents / 100).toFixed(2)} daily budget.`,
    );
  } else if (share) {
    parts.push(
      share.doppelPercent == null
        ? `How much of your ${share.label} plan window doppel used is not known yet.`
        : `doppel and the sessions it started used ${percentOf(share.doppelPercent)} of your ${share.label} plan window (${dollars(share.doppelUsd)} at API prices).`,
    );
    const resets =
      share.resetsAtMs == null ? "" : ` and resets at ${doppelClock(share.resetsAtMs)}`;
    parts.push(`The window is ${percentOf(share.usedPercent)} used${resets}.`);
  } else if (spent > 0) {
    parts.push(`doppel and the sessions it started cost ${dollars(spent)} in the last 24 hours.`);
  }
  if (
    view.dailyBudgetCents === 0 &&
    view.planCeilingPercent > 0 &&
    (share || view.planUsedPercent != null)
  ) {
    parts.push(`doppel steps aside at ${view.planCeilingPercent}%.`);
  }
  const pace = paceSentence(view);
  if (pace) parts.push(pace);
  parts.push("Click to set a budget.");
  return parts.join(" ");
}

/** The meter under the message box: the bar, what it says, and what it
 *  stands for. */
export interface DoppelMeter {
  bar: DoppelUsageMeter | null;
  text: string;
  detail: string;
}

/**
 * What doppel used, said once for every project it watches: the budget and
 * the harness are shared, so this is not about the project open. A project
 * whose own settings hold doppel to less counts with its tighter pace;
 * spend and tokens are those of all of them.
 */
export function doppelMeter(views: DoppelView[]): DoppelMeter | null {
  const tightest = views.reduce<DoppelView | null>(
    (a, b) => (a == null || PACE_RANK[paceOf(b)] > PACE_RANK[paceOf(a)] ? b : a),
    null,
  );
  if (!tightest) return null;
  const sum = (f: (v: DoppelView) => number) => views.reduce((n, v) => n + f(v), 0);
  const all: DoppelView = {
    ...tightest,
    // Already across every project.
    spentTodayUsd: Math.max(...views.map((v) => v.spentTodayUsd)),
    costTodayUsd: sum((v) => v.costTodayUsd ?? 0),
    tokensToday: sum((v) => v.tokensToday),
    strongTokensToday: sum((v) => v.strongTokensToday),
    dispatchedTokensToday: sum((v) => v.dispatchedTokensToday),
  };
  return { bar: doppelUsageMeter(all), text: doppelUsage(all), detail: usageDetail(all) };
}

/** Why something did not start, phrased for an inline hint. */
export function doppelSkipLabel(skip: DoppelRunSkip): string {
  switch (skip) {
    case "already_running":
      return "doppel is already working on this project — try again in a moment";
    case "session_working":
      return "a project session is still working";
    case "no_harness":
      return "no harness (Claude Code, Codex or OpenCode) is installed";
    case "disabled":
      return "doppel is turned off";
    case "daily_cap":
      return "today's runs for this project are used up";
    case "paused":
      return "doppel is paused for this project";
    case "nothing_new":
      return "nothing new to check";
    case "plan_nearly_used":
      return "your plan is nearly used up, so doppel is holding back";
    case "saving_budget":
      return "saving what is left of your budget";
    case "budget_spent":
      return "today's budget is spent, so doppel is holding back — change it in Settings → doppel";
    case "not_saved":
      return "your message could not be saved, so nothing was sent";
    default:
      return "that did not work — see the raum log";
  }
}

/** How a closed row explains itself. */
export function doppelClosedLabel(item: DoppelItem): string {
  switch (item.status) {
    case "done":
      if (item.pr?.state === "merged") return `Handled · PR #${item.pr.number} merged`;
      return item.note ? `done — ${item.note}` : "done";
    case "dismissed":
      return item.dismissReason === "wrong" ? "dismissed as wrong" : "dismissed";
    case "snoozed":
      return "snoozed";
    case "ignored":
      return "left alone for a week — taken as not interested";
    case "retired":
      return item.note ? `retired — ${item.note}` : "retired";
    default:
      return item.status;
  }
}

// ── The chat ─────────────────────────────────────────────────────────────

/** Where a piece of doppel's work stands, as its entry says it. */
export type DoppelJobState = "working" | "needs" | "waiting" | "done" | "closed" | "settled";

/**
 * One piece of doppel's work: a card it raised or something it follows, with
 * every line it wrote about it. It is one entry in the conversation that
 * changes in place as the work goes on, never one message per event; what it
 * wrote along the way are its steps.
 */
export interface DoppelJob {
  /** `i:<card id>`, or `d:<duty id>` for a duty without a card. */
  id: string;
  /** The card, live or closed. */
  item?: DoppelItem;
  closed: boolean;
  /** The live duty about it, if any. */
  duty?: DoppelDuty;
  /** What doppel wrote about it, oldest first. */
  messages: DoppelMessage[];
}

/** One thing in the conversation: a message to or from the user, a piece of
 *  work doppel does, or a question it asks. */
export type DoppelEntry = { key: string; atMs: number; slug: string } & (
  | {
      kind: "message";
      message: DoppelMessage;
      /** The changes this row reports or asks about (`receiptSeq`). */
      effects: DoppelEffect[];
    }
  | { kind: "job"; job: DoppelJob }
  | { kind: "checks"; question: DoppelCheckQuestion }
  | { kind: "text_approval"; approval: DoppelTextApproval }
  | { kind: "consent"; source: DoppelSource }
  | { kind: "offer"; offer: DoppelPermissionOffer }
  | { kind: "situation_question"; question: DoppelSituationQuestion }
);

/** Who an entry is from, for grouping bubbles. */
export const doppelEntrySide = (e: DoppelEntry): "user" | "doppel" | "event" =>
  e.kind === "message" ? e.message.role : "doppel";

/** Where a job stands. A card someone works on, or doppel investigates, is
 *  being worked on; an open card, a duty that waits for the user and a fix
 *  pull request that is green and open need the user; a duty waiting on an
 *  agent or someone else waits. A duty no longer live has settled. */
export function doppelJobState(
  job: DoppelJob,
  view: Pick<DoppelView, "activity" | "running" | "researching">,
): DoppelJobState {
  const item = job.item;
  if (item) {
    if (job.closed) return item.status === "done" ? "done" : "closed";
    const busy =
      view.researching.includes(item.id) ||
      doppelActivities(view).some((a) => a.itemId === item.id);
    if (item.status === "claimed" || item.status === "landed" || busy) return "working";
    if (item.status === "done") return "done";
    return "needs";
  }
  const duty = job.duty;
  if (!duty) return "settled";
  switch (duty.nextActor) {
    case "developer":
      return "needs";
    case "doppel":
      return "working";
    default:
      return "waiting";
  }
}

/** What a job's state says beside its title. */
export function doppelJobStateLabel(job: DoppelJob, state: DoppelJobState): string {
  switch (state) {
    case "working":
      return "Working";
    case "needs":
      return "Needs you";
    case "waiting":
      return job.duty?.nextActor === "agent" ? "Waiting on the agent" : "Waiting on someone";
    case "done":
      return "Done";
    case "closed":
      switch (job.item?.status) {
        case "dismissed":
          return "Dismissed";
        case "snoozed":
          return "Snoozed";
        case "retired":
          return "Retired";
        case "ignored":
          return "Left alone";
        default:
          return "Closed";
      }
    default:
      return "";
  }
}

/** A job's headline: the card's or duty's title. A duty that settled and left
 *  the view has none: its newest line says it. */
export function doppelJobTitle(job: DoppelJob): string | undefined {
  return job.item?.title ?? job.duty?.title;
}

/** When a job last changed: what doppel last wrote about it, when it was
 *  closed, or when it was raised. */
function jobAt(job: DoppelJob): number {
  const last = job.messages.at(-1)?.atMs ?? 0;
  const closed = job.closed ? (job.item?.closedAtMs ?? job.item?.updatedAtMs ?? 0) : 0;
  return Math.max(last, closed, job.item?.createdAtMs ?? 0);
}

/**
 * The conversation with one or more projects, oldest first: what the user
 * wrote and doppel's answers, each piece of work doppel does as one job where
 * it last changed (a card, live or closed, or a duty it wrote about, with
 * every line it wrote about it), the questions about where a project stands
 * and which checks doppel may run where they were asked (the checks right
 * under the overview posted with them), and the questions that block until
 * answered (a permission, a watch from the repository) at the end. A check
 * doppel proposes is no row of its own: it is an item of the check question.
 * `older`: pages loaded by scrolling up, per project; they merge in before
 * the view's own messages, each message and effect once.
 */
export function doppelTimeline(
  views: DoppelView[],
  older: Record<string, readonly DoppelThreadPage[]> = {},
): DoppelEntry[] {
  const entries: DoppelEntry[] = [];
  const asks: DoppelEntry[] = [];
  for (const view of views) {
    const slug = view.projectSlug;
    const shown = new Set([...view.items, ...view.closed].map((i) => i.id));
    const pages = older[slug] ?? [];
    // The view's copy wins: it is the newer one.
    const bySeq = new Map<number, DoppelMessage>();
    for (const m of [...pages.flatMap((p) => p.messages), ...view.thread]) bySeq.set(m.seq, m);
    const byId = new Map<number, DoppelEffect>();
    for (const e of [...pages.flatMap((p) => p.effects), ...(view.effects ?? [])])
      byId.set(e.id, e);
    const reported = new Map<number, DoppelEffect[]>();
    for (const e of [...byId.values()].sort(
      (a, b) => a.messageSeq - b.messageSeq || a.ord - b.ord,
    )) {
      if (e.receiptSeq == null) continue;
      reported.set(e.receiptSeq, [...(reported.get(e.receiptSeq) ?? []), e]);
    }
    const thread = [...bySeq.values()].sort((a, b) => a.seq - b.seq);
    // Every card is a job, live or closed; a duty becomes one once doppel
    // wrote about it.
    const jobs = new Map<string, DoppelJob>();
    // A card that joined another is part of that one's job: what is said
    // about it goes there.
    const host = new Map<string, string>();
    for (const item of [...view.items, ...view.closed]) {
      if (item.joinedInto && shown.has(item.joinedInto)) host.set(item.id, item.joinedInto);
    }
    for (const item of view.items) {
      if (host.has(item.id)) continue;
      jobs.set(`i:${item.id}`, { id: `i:${item.id}`, item, closed: false, messages: [] });
    }
    for (const item of view.closed) {
      if (host.has(item.id)) continue;
      jobs.set(`i:${item.id}`, { id: `i:${item.id}`, item, closed: true, messages: [] });
    }
    const jobOfCard = (id: string) => jobs.get(`i:${host.get(id) ?? id}`);
    const duties = view.duties ?? [];
    for (const duty of duties) {
      if (!doppelDutyLive(duty) || !duty.itemId) continue;
      const job = jobOfCard(duty.itemId);
      if (job && !job.duty) job.duty = duty;
    }
    const jobOf = (message: DoppelMessage): DoppelJob | undefined => {
      if (message.itemId && shown.has(message.itemId)) return jobOfCard(message.itemId);
      if (!message.dutyId) return undefined;
      const duty = duties.find((d) => d.id === message.dutyId);
      const live = duty && doppelDutyLive(duty) ? duty : undefined;
      if (live?.itemId && shown.has(live.itemId)) return jobOfCard(live.itemId);
      const id = `d:${message.dutyId}`;
      let job = jobs.get(id);
      if (!job) {
        job = { id, duty: live, closed: false, messages: [] };
        jobs.set(id, job);
      }
      return job;
    };
    for (const message of thread) {
      // What the user wrote, doppel's answers to it and the lines that
      // report or ask about a change the user's message made stay the
      // conversation; the rest is about a piece of work and goes into it.
      const effects = reported.get(message.seq) ?? [];
      const about =
        message.role === "user" || message.replyTo != null || effects.length > 0
          ? undefined
          : jobOf(message);
      if (about) {
        about.messages.push(message);
        continue;
      }
      entries.push({
        kind: "message",
        key: `${slug}:m:${message.seq}`,
        atMs: message.atMs,
        slug,
        message,
        effects,
      });
    }
    for (const job of jobs.values()) {
      entries.push({ kind: "job", key: `${slug}:j:${job.id}`, atMs: jobAt(job), slug, job });
    }
    // doppel's question about where the project stands: where it was asked.
    const question = view.situationQuestion;
    if (question) {
      entries.push({
        kind: "situation_question",
        key: `${slug}:q:${question.id}`,
        atMs: question.askedMs,
        slug,
        question,
      });
    }
    const checks = view.checkQuestion;
    if (checks) {
      entries.push({
        kind: "checks",
        key: `${slug}:k:${checks.id}`,
        atMs: checks.askedMs,
        slug,
        question: checks,
      });
    }
    // Whether doppel may follow a project's DOPPEL.md or `.raum.toml`
    // instructions as they are now: it blocks nothing, but nothing those
    // texts say starts work until it is answered.
    for (const approval of view.textApprovals ?? []) {
      asks.push({
        kind: "text_approval",
        key: `${slug}:t:${approval.path}`,
        atMs: Number.MAX_SAFE_INTEGER,
        slug,
        approval,
      });
    }
    for (const offer of view.permissionOffers) {
      asks.push({
        kind: "offer",
        key: `${slug}:o:${offer.capability}`,
        atMs: Number.MAX_SAFE_INTEGER,
        slug,
        offer,
      });
    }
    for (const source of doppelConsentRequests(view)) {
      asks.push({
        kind: "consent",
        key: `${slug}:c:${source.id}`,
        atMs: Number.MAX_SAFE_INTEGER,
        slug,
        source,
      });
    }
  }
  // At the same moment the check question comes after the overview it was
  // posted with.
  const rank = (e: DoppelEntry) =>
    e.kind === "message" ? e.message.seq : e.kind === "checks" ? Number.MAX_SAFE_INTEGER : 0;
  entries.sort((a, b) => a.atMs - b.atMs || rank(a) - rank(b));
  // What the repository asks to run blocks everything else: last, so it is
  // what the chat opens on.
  asks.sort((a, b) => Number(a.kind === "consent") - Number(b.kind === "consent"));
  return [...entries, ...asks];
}

/** "14:05". */
export function doppelClock(atMs: number): string {
  const d = new Date(atMs);
  return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** The day a message was sent, as a chat's separator says it: "Today",
 *  "Yesterday", else "Mon 30 Nov" (with the year when it is another one). */
export function doppelDay(atMs: number, now: number): string {
  const day = (ms: number) => {
    const d = new Date(ms);
    return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  };
  const days = Math.round((day(now) - day(atMs)) / 86_400_000);
  if (days <= 0) return "Today";
  if (days === 1) return "Yesterday";
  const d = new Date(atMs);
  const label = `${WEEKDAYS[d.getDay()]} ${d.getDate()} ${MONTHS[d.getMonth()]}`;
  return d.getFullYear() === new Date(now).getFullYear() ? label : `${label} ${d.getFullYear()}`;
}

export function __resetDoppelForTests(): void {
  freshSetup = false;
  setViews(reconcile({}));
  closeDoppelInbox();
  showDoppelProject(null);
  setReaction(null);
  setBriefingSignal(null);
  memoryFlags.clear();
  setIntroRead(readFlag(INTRO_KEY));
  projects.reset();
}

export function __setDoppelViewForTests(view: DoppelView): void {
  setViews(view.projectSlug, reconcile(view));
}
