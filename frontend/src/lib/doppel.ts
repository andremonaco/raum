/**
 * Doppel — frontend mirror of the developer's "second self": the per-project
 * background agent kept by `src-tauri/src/commands/doppel`.
 *
 * One `DoppelView` per project (ledger items, the conversation, standing
 * instructions, run budget), fetched with `doppel_get` and re-fetched on
 * every `doppel-changed` event. Nothing is patched optimistically: the
 * ledger on disk is the single authority and a round trip is a local read.
 *
 * Starting or fixing an item goes through the same `raum:spawn-requested`
 * event every other pane uses, so the session Doppel "dispatched" is an
 * ordinary, visible harness pane. The launch prompt carries a `doppel:<id>`
 * marker; the backend reads it off the harness's first prompt and binds the
 * item to that exact session, so the card ticks itself when the session ends.
 */

import { createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type { AgentKind } from "./agentKind";
import { setSidebarHidden, sidebarHidden } from "./sidebarVisibility";
import { clearWorktreeListCache, refreshWorktreeList } from "../stores/worktreeStore";
import {
  adoptOrphanSession,
  isPaneMinimized,
  restorePane,
  runtimeLayoutStore,
  setFocusedPaneId,
} from "../stores/runtimeLayoutStore";
import { terminalStore } from "../stores/terminalStore";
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

/** The software lifecycle Doppel keeps company through, in order. Mirror of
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
  /** The session in `claimedBy` was started from Doppel (a card's start or
   *  fix button, or a fix Doppel dispatched on its own). */
  dispatched?: boolean;
  /** The look that raised this had read text written outside the project
   *  (an issue, someone's pull request, the web): Doppel never starts a fix
   *  for it on its own. */
  outsideInput?: boolean;
  /** The pull request a fix started from Doppel opened, as last seen. */
  pr?: DoppelPr;
  /** What a look wanted a stronger agent to do while that capability is set
   *  to "when I click": the card recommends it. */
  recommended?: "research" | "fix";
}

/** Mirror of `raum_core::doppel::FixPr`. */
export interface DoppelPr {
  number: number;
  url: string;
  state: "open" | "merged" | "closed";
  checks: "green" | "red" | "pending" | "none";
}

/** How the user took a report, as kept in Doppel's memory. Mirror of
 *  `raum_core::doppel::Response`. */
export type DoppelResponse = "none" | "acted" | "rejected" | "wrong" | "redundant";

/** Something Doppel concluded about the developer from how its reports were
 *  taken. Mirror of `raum_core::doppel::Lesson`. */
export interface DoppelLesson {
  id: string;
  text: string;
  /** `values` (raise more of this), `avoids` (a higher bar for this),
   *  `habit` (how they work). */
  kind: "values" | "avoids" | "habit";
  createdAtMs: number;
  updatedAtMs: number;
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
}

export interface DoppelRule {
  id: string;
  text: string;
  watch?: string;
  createdAtMs: number;
  /** Doppel wrote this itself after its reports kept going unanswered. */
  learned?: boolean;
}

export interface DoppelMessage {
  seq: number;
  atMs: number;
  role: "user" | "doppel" | "event";
  text: string;
  itemId?: string;
}

export interface DoppelFact {
  id: string;
  topic: string;
  text: string;
  atMs: number;
}

export type DoppelProbeStatus = "proposed" | "allowed" | "denied";

/** A read-only command Doppel runs on the heartbeat to observe the system. */
export interface DoppelProbe {
  id: string;
  command: string;
  purpose: string;
  status: DoppelProbeStatus;
  createdAtMs: number;
  lastRunMs: number;
  lastExit?: number;
  lastOutput: string;
}

export interface DoppelKnowledge {
  facts: DoppelFact[];
  probes: DoppelProbe[];
  lastStudyMs: number;
}

export interface DoppelSettings {
  research: DoppelAutonomy;
  fix: DoppelAutonomy;
  observe: DoppelAutonomy;
  autoMergeDependabot: DoppelDependabotMerge;
  heartbeatMinutes: number;
  ideasDays: number;
}

/** Mirror of `commands::doppel::DoppelView`. */
export interface DoppelView {
  projectSlug: string;
  enabled: boolean;
  paused: boolean;
  running: boolean;
  /** How the project is being worked on — Doppel's effort follows it. */
  tempo: DoppelTempo;
  /** Percent of the plan in use, as a harness last reported it. */
  planUsedPercent: number | null;
  /** Doppel is holding its routine work back because the plan is nearly used. */
  backingOff: boolean;
  /** One sentence on what happened while the user was away, if anything. */
  brief: string | null;
  scoutsToday: number;
  dailyScoutCap: number;
  researching: string[];
  harness: AgentKind | null;
  model: string;
  strongHarness: AgentKind | null;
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
  /** What Doppel has learned about the developer; forgettable one by one. */
  lessons: DoppelLesson[];
  settings: DoppelSettings;
  globalInstructions: string[];
  globalMuted: string[];
  suggestGlobalMute: string[];
}

export type DoppelTempo = "active" | "production" | "quiet";

/** What a tempo means, in the words shown next to the project name. */
export function doppelTempoLabel(tempo: DoppelTempo): string {
  switch (tempo) {
    case "active":
      return "You are working on this project, so Doppel keeps up with you.";
    case "production":
      return "Not being worked on but deployed, so Doppel is operating and researching it.";
    case "quiet":
      return "Not being worked on, so Doppel only raises what cannot wait.";
  }
}

export type DoppelRunSkip =
  | "disabled"
  | "paused"
  | "already_running"
  | "nothing_new"
  | "daily_cap"
  | "no_harness"
  | "unknown_project"
  | "plan_nearly_used";

/** What the dot shows. `attention` is the only coloured state. */
export type DoppelPresence = "off" | "paused" | "thinking" | "attention" | "idle";

const [views, setViews] = createStore<Record<string, DoppelView>>({});

export const doppelView = (slug: string | undefined): DoppelView | undefined =>
  slug ? views[slug] : undefined;

/** Every project view loaded so far. Reactive. */
export const allDoppelViews = (): DoppelView[] => Object.values(views);

/** The Doppel item a session was started for, if Doppel started it. */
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

export type DoppelScope = "project" | "all";

/** Whether the inbox is open, and how. Lives here rather than in the
 *  sidebar so the shortcut and the arrival toast can open it even while the
 *  sidebar is hidden (opening reveals the sidebar, which holds the anchor). */
export interface DoppelInboxState {
  open: boolean;
  /** Put the cursor in the message box (the shortcut does). */
  focusComposer: boolean;
  /** Start in the all-projects scope (a toast about another project). */
  scope: DoppelScope;
}

const CLOSED_INBOX: DoppelInboxState = { open: false, focusComposer: false, scope: "project" };
const [inbox, setInbox] = createSignal<DoppelInboxState>(CLOSED_INBOX);

export const doppelInbox = inbox;

export function openDoppelInbox(opts: { focusComposer?: boolean; scope?: DoppelScope } = {}): void {
  if (sidebarHidden()) setSidebarHidden(false);
  setInbox({
    open: true,
    focusComposer: opts.focusComposer ?? false,
    scope: opts.scope ?? "project",
  });
}

export function closeDoppelInbox(): void {
  if (inbox().open) setInbox(CLOSED_INBOX);
}

export async function refreshDoppel(slug: string): Promise<void> {
  try {
    const view = await invoke<DoppelView | null>("doppel_get", { projectSlug: slug });
    if (view) setViews(slug, reconcile(view));
  } catch {
    // Tauri unavailable (unit tests) or doppel not registered — stay empty.
  }
}

let listening: Promise<void> | undefined;
/** Subscribe once to `doppel-changed` (an empty slug means "every project")
 *  and to `doppel-dispatch` (Doppel decided to fix something on its own). */
export function ensureDoppelListener(): Promise<void> {
  listening ??= Promise.all([
    listen<{ projectSlug: string }>("doppel-changed", (ev) => {
      const slug = ev.payload?.projectSlug;
      const targets = slug ? [slug] : Object.keys(views);
      for (const s of targets) void refreshDoppel(s);
    }),
    listen<{ projectSlug: string; itemId: string }>("doppel-dispatch", (ev) => {
      const { projectSlug, itemId } = ev.payload ?? {};
      if (!projectSlug || !itemId) return;
      // Nobody clicked, so nobody is looking: a failure has to land in the
      // thread or the item would just sit there.
      void fixDoppelItem(projectSlug, itemId, { reportFailure: true });
    }),
  ])
    .then(() => undefined)
    .catch(() => undefined);
  return listening;
}

export const setDoppelEnabled = (enabled: boolean) => invoke("doppel_set_enabled", { enabled });

export const setDoppelPaused = (slug: string, paused: boolean) =>
  invoke("doppel_set_paused", { projectSlug: slug, paused });

export const dismissDoppelItem = (slug: string, id: string, reason: DoppelDismissReason) =>
  invoke("doppel_item_dismiss", { projectSlug: slug, id, reason });

export const snoozeDoppelItem = (slug: string, id: string, hours: number) =>
  invoke("doppel_item_snooze", { projectSlug: slug, id, hours });

export const restoreDoppelItem = (slug: string, id: string) =>
  invoke("doppel_item_restore", { projectSlug: slug, id });

/** The inbox showed this project's content. `itemIds` are the cards that
 *  were actually on screen; only those count towards "seen and left alone". */
export const markDoppelSeen = (slug: string, itemIds: string[] = []) =>
  invoke("doppel_mark_seen", { projectSlug: slug, itemIds });

export const addDoppelRule = (slug: string, text: string, watch?: string) =>
  invoke("doppel_rule_add", { projectSlug: slug, text, watch: watch ?? null });

export const removeDoppelRule = (slug: string, id: string) =>
  invoke("doppel_rule_remove", { projectSlug: slug, id });

/** Add an instruction for every project; `watch` switches it off everywhere. */
export const addGlobalDoppelRule = (text: string, watch?: string) =>
  invoke("doppel_global_rule_add", { text, watch: watch ?? null });

export const removeGlobalDoppelRule = (target: { text?: string; watch?: string }) =>
  invoke("doppel_global_rule_remove", { text: target.text ?? null, watch: target.watch ?? null });

export const setDoppelProbe = (slug: string, id: string, status: DoppelProbeStatus) =>
  invoke("doppel_probe_set", { projectSlug: slug, id, status });

export const forgetDoppelKnowledge = (slug: string, id: string) =>
  invoke("doppel_knowledge_forget", { projectSlug: slug, id });

export const forgetDoppelLesson = (slug: string, id: string) =>
  invoke("doppel_lesson_forget", { projectSlug: slug, id });

/** Tell Doppel a fact, or give it a probe to run. Resolves with the reason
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

/** Have Doppel study the project's chats and infrastructure files now. */
export async function studyWithDoppel(slug: string): Promise<DoppelRunSkip | null> {
  try {
    await invoke("doppel_study", { projectSlug: slug });
    return null;
  } catch (e) {
    return asSkip(e);
  }
}

/** Which lifecycle stage an item belongs to. Mirror of `DoppelItem::stage`. */
export function doppelStage(item: Pick<DoppelItem, "watch" | "kind">): DoppelStage {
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

const ACTION_ORDER: DoppelAction[] = ["start", "investigate", "fix"];

function actionAvailable(action: DoppelAction, view: DoppelView): boolean {
  switch (action) {
    case "start":
      return view.harness != null;
    case "investigate":
      return view.settings.research !== "off";
    case "fix":
      return view.settings.fix !== "off" && view.strongHarness != null;
  }
}

/** The one action a card recommends, and the others it still offers. The
 *  recommendation follows what is known: with a report in hand the fix is
 *  next; a risk nobody has looked into wants investigating first; anything
 *  else is a task to start. A card a look explicitly asked a stronger
 *  agent for (`recommended`) leads with that instead. Actions switched off
 *  in "What it may do" (or without a harness to run them) are not offered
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
      return "Doppel recommends investigating this";
    case "fix":
      return "Doppel recommends fixing this";
    default:
      return null;
  }
}

/** Whether a new card is worth interrupting for. Risks, and what sits in
 *  review, ship and operate, are; ideas, plans and loose ends only light the
 *  dot. */
export function doppelToastworthy(item: Pick<DoppelItem, "kind" | "watch">): boolean {
  if (item.kind === "risk") return true;
  const stage = doppelStage(item);
  return stage === "review" || stage === "ship" || stage === "operate";
}

/** What one project's view held at the last look, to tell what is new. */
export interface DoppelMark {
  /** Every item id, open or closed — a restored item is not news. */
  items: Set<string>;
  /** Highest thread sequence number. */
  seq: number;
}

export function doppelMark(view: DoppelView): DoppelMark {
  return {
    items: new Set([...view.items, ...view.closed].map((i) => i.id)),
    seq: view.thread.reduce((max, m) => Math.max(max, m.seq), 0),
  };
}

/** What arrived since `before` that is worth a toast: new open cards that
 *  pass {@link doppelToastworthy}, and Doppel answering the user — a reply
 *  to something they wrote, or an investigation's report. Study summaries,
 *  learned notices and health-check requests only light the dot. */
export function doppelArrivals(
  before: DoppelMark,
  view: DoppelView,
): { items: DoppelItem[]; messages: DoppelMessage[] } {
  const items = view.items.filter(
    (i) => i.status === "open" && !before.items.has(i.id) && doppelToastworthy(i),
  );
  const messages: DoppelMessage[] = [];
  let lastSpeaker: DoppelMessage["role"] | undefined;
  for (const m of view.thread) {
    if (m.seq > before.seq && m.role === "doppel" && (m.itemId || lastSpeaker === "user")) {
      messages.push(m);
    }
    if (m.role !== "event") lastSpeaker = m.role;
  }
  return { items, messages };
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

/** The one thing a toast is about: the most pressing new card (risks first,
 *  then the stage nearest to production, the active project before others,
 *  newest first), else Doppel's latest answer. */
export function doppelToastPick(
  arrived: { view: DoppelView; items: DoppelItem[]; messages: DoppelMessage[] }[],
  activeSlug: string | undefined,
): DoppelToastPick | null {
  const items = arrived.flatMap((a) => a.items.map((item) => ({ item, view: a.view })));
  if (items.length > 0) {
    items.sort(
      (a, b) =>
        Number(b.item.kind === "risk") - Number(a.item.kind === "risk") ||
        STAGE_URGENCY[doppelStage(a.item)] - STAGE_URGENCY[doppelStage(b.item)] ||
        Number(b.view.projectSlug === activeSlug) - Number(a.view.projectSlug === activeSlug) ||
        b.item.createdAtMs - a.item.createdAtMs,
    );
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

/** Run a card's action from outside the inbox (the arrival toast). Resolves
 *  with what to tell the user when it did not work, else `null`. */
export async function performDoppelAction(
  action: DoppelAction,
  args: { slug: string; rootPath: string | undefined; view: DoppelView; item: DoppelItem },
): Promise<string | null> {
  switch (action) {
    case "start": {
      const harness = args.view.harness;
      if (!harness || !args.rootPath) return "no harness to start";
      await startDoppelItem({
        slug: args.slug,
        rootPath: args.rootPath,
        harness,
        item: args.item,
      });
      return null;
    }
    case "investigate": {
      const skip = await researchDoppelItem(args.slug, args.item.id);
      return skip ? doppelSkipLabel(skip) : null;
    }
    case "fix":
      return fixDoppelItem(args.slug, args.item.id, { reportFailure: true });
  }
}

export function configureDoppel(view: DoppelView, patch: Partial<DoppelSettings>): Promise<void> {
  return invoke("doppel_configure", {
    settings: { ...view.settings, ...patch },
    strongHarness: view.strongHarness === view.harness ? null : view.strongHarness,
    strongModel: view.strongModel || null,
  });
}

function asSkip(e: unknown): DoppelRunSkip {
  return typeof e === "string" ? (e as DoppelRunSkip) : "unknown_project";
}

/** Resolves with the skip reason when the look did not start, else `null`. */
export async function runDoppelNow(slug: string): Promise<DoppelRunSkip | null> {
  try {
    await invoke("doppel_run_now", { projectSlug: slug });
    return null;
  } catch (e) {
    return asSkip(e);
  }
}

/** Write to Doppel. Resolves once it has answered (or could not). */
export async function sendToDoppel(slug: string, text: string): Promise<DoppelRunSkip | null> {
  try {
    await invoke("doppel_send", { projectSlug: slug, text });
    return null;
  } catch (e) {
    return asSkip(e);
  }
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

/** The prompt a harness is launched with for `item`. The trailing marker is
 *  how the backend binds the resulting session to the item — keep the
 *  `doppel:<id>` spelling in sync with `raum_core::doppel::ledger::claim_marker`. */
export function doppelLaunchPrompt(
  item: Pick<DoppelItem, "id" | "title" | "prompt" | "why">,
): string {
  const body = item.prompt.trim() || item.title.trim();
  const why = item.why.trim();
  return [body, why ? `\nContext: ${why}` : "", `\n(doppel:${item.id})`].join("\n").trim();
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

interface FixPlan {
  branch: string;
  prompt: string;
  harness: AgentKind;
  model: { model: string; effort?: string } | null;
}

/** Hand an item to the stronger agent: fresh worktree on a `doppel/…`
 *  branch, a visible harness pane in it, pre-loaded with the fix prompt
 *  (which ends in "open a pull request"). Resolves with an error message
 *  when the worktree could not be created, else `null`. */
export async function fixDoppelItem(
  slug: string,
  id: string,
  opts: { reportFailure?: boolean } = {},
): Promise<string | null> {
  const error = await startFix(slug, id);
  // A failure is also written into the thread, so it is not lost when the
  // inbox closes (or was never open, for a fix Doppel started itself).
  if (error && opts.reportFailure) {
    void invoke("doppel_dispatch_failed", { projectSlug: slug, id, error }).catch(() => undefined);
  }
  return error;
}

async function startFix(slug: string, id: string): Promise<string | null> {
  let plan: FixPlan;
  try {
    plan = await invoke<FixPlan>("doppel_fix_plan", { projectSlug: slug, id });
  } catch (e) {
    return typeof e === "string" ? e : "could not plan the fix";
  }
  let path: string;
  try {
    const created = await invoke<{ path: string }>("worktree_create", {
      projectSlug: slug,
      branch: plan.branch,
      options: {
        createBranch: true,
        fromRef: null,
        baseBranch: null,
        skipHydration: false,
        pathStrategy: null,
        pathPatternOverride: null,
      },
      onProgress: new Channel<unknown>(),
    });
    path = created.path;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  } finally {
    clearWorktreeListCache(slug);
    void refreshWorktreeList(slug).catch(() => undefined);
  }
  // In the background: Doppel does this on its own time, so the session
  // must not take over the grid or the focus. It gets no pane; it shows up
  // as a chip in the dock and can be brought forward from there or from its
  // card.
  let sessionId: string;
  try {
    sessionId = await invoke<string>("terminal_spawn_background", {
      projectSlug: slug,
      worktreeId: path,
      kind: plan.harness,
      initialPrompt: plan.prompt,
      modelOverride: plan.model ?? null,
    });
  } catch (e) {
    return typeof e === "string" ? e : "could not start the session";
  }
  await invoke("doppel_item_started", {
    projectSlug: slug,
    id,
    harness: plan.harness,
    sessionId,
  });
  return null;
}

/**
 * Bring the session working on `item` forward. Sessions Doppel dispatches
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
 * reason. A watch that could not be read is not counted as checked, however
 * recently it last answered.
 */
export function doppelReceipt(
  views: Pick<DoppelView, "checkedAtMs" | "blind">[],
  now: number,
): { line: string; blind: string | null } {
  const checked = new Map<string, number>();
  const blind = new Map<string, string>();
  for (const view of views) {
    for (const [watch, reason] of Object.entries(view.blind)) blind.set(watch, reason);
  }
  for (const view of views) {
    for (const [watch, at] of Object.entries(view.checkedAtMs)) {
      if (blind.has(watch) || !(at > 0)) continue;
      checked.set(watch, Math.max(at, checked.get(watch) ?? 0));
    }
  }
  const byReason = new Map<string, string[]>();
  for (const watch of inWatchOrder([...blind.keys()])) {
    const reason = blind.get(watch)!;
    byReason.set(reason, [...(byReason.get(reason) ?? []), doppelWatchShort(watch)]);
  }
  const blindLine =
    byReason.size > 0
      ? `Could not see: ${[...byReason].map(([reason, w]) => `${listWords(w)} (${reason})`).join("; ")}`
      : null;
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

const isThinking = (view: DoppelView) => view.running || view.researching.length > 0;

/** What the dot shows for one project. Something new always wins: the one
 *  coloured state must not disappear just because Doppel is also busy. */
export function doppelPresence(view: DoppelView | undefined): DoppelPresence {
  if (!view || !view.enabled) return "off";
  if (view.unseen > 0) return "attention";
  if (isThinking(view)) return "thinking";
  if (view.paused) return "paused";
  return "idle";
}

/** The one card that needs the user, when exactly one does: an open card
 *  and nothing else waiting for an answer (a health check to allow). */
function onlyCard(view: DoppelView): DoppelItem | undefined {
  const open = view.items.filter((i) => i.status === "open");
  const asks = view.knowledge.probes.filter((p) => p.status === "proposed").length;
  return open.length === 1 && asks === 0 ? open[0] : undefined;
}

function statusLine(view: DoppelView, headline: boolean): { text: string; titled: boolean } {
  if (!view.enabled) return { text: "off", titled: false };
  const busy = view.researching.length > 0 ? "investigating…" : view.running ? "checking…" : null;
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
  if (view.items.length > 0) return { text: `${view.items.length} open`, titled: false };
  return { text: "all quiet", titled: false };
}

/** The few words about one project. With `headline`, a single card that
 *  needs the user is named by its title instead of being counted. */
export function doppelStatusLine(view: DoppelView, opts: { headline?: boolean } = {}): string {
  return statusLine(view, opts.headline ?? false).text;
}

/** Doppel is one thing to the user, however many projects it watches: the
 *  dot and its few words speak for all of them, led by the active one. */
export function doppelOverview(
  views: DoppelView[],
  activeSlug: string | undefined,
): { presence: DoppelPresence; line: string; unseen: number } {
  const active = views.find((v) => v.projectSlug === activeSlug);
  if (views.every((v) => !v.enabled)) return { presence: "off", line: "off", unseen: 0 };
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
  const here = active ? statusLine(active, true) : { text: "all quiet", titled: false };
  const parts = [here.text];
  if (elsewhere > 0) parts.push(`${elsewhere} new in other projects`);
  // Stepping aside is a choice Doppel made for the user; say it where they
  // look, not only in the inbox footer.
  const holding = [...(active ? [active] : []), ...others].find(
    (v) => v.enabled && !v.paused && v.backingOff,
  );
  if (holding) {
    const pct = holding.planUsedPercent;
    parts.push(`holding back (plan ${pct == null ? "nearly used" : `${pct}% used`})`);
  }
  // What it cannot see matters less than a card or holding back: only said
  // when neither is.
  const blind = active?.enabled && !active.paused ? Object.keys(active.blind).length : 0;
  if (blind > 0 && !here.titled && !holding) {
    parts.push(`can't see ${blind} ${blind === 1 ? "check" : "checks"}`);
  }
  return { presence, line: parts.join(" · "), unseen: (active?.unseen ?? 0) + elsewhere };
}

/** Unsent text per project, so closing the inbox (Esc, a click outside)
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

/** What Doppel itself consumed in the last 24 h: cheap looks, stronger-agent
 *  investigations, tokens, and cost where the harness reports one. */
export function doppelUsage(view: DoppelView): string {
  // The cap is this project's share of the day's budget, by its tempo.
  const parts = [`${view.runsToday}/${view.dailyRunCap} checks`];
  if (view.scoutsToday > 0) parts.push(`${view.scoutsToday} researched`);
  if (view.strongRunsToday > 0) {
    parts.push(`${view.strongRunsToday}/${view.dailyStrongCap} investigations`);
  }
  const tokens = view.tokensToday + view.strongTokensToday;
  if (tokens > 0) parts.push(`${compactTokens(tokens)} tokens`);
  if (view.dispatchedTokensToday > 0) {
    parts.push(`${compactTokens(view.dispatchedTokensToday)} in sessions it started`);
  }
  if (view.costTodayUsd != null) {
    parts.push(`$${view.costTodayUsd < 0.01 ? "<0.01" : view.costTodayUsd.toFixed(2)}`);
  }
  const today = `${parts.join(" · ")} today`;
  if (view.backingOff) {
    return `holding back — your plan is ${view.planUsedPercent ?? "nearly"}% used · ${today}`;
  }
  return view.planUsedPercent == null ? today : `${today} · plan ${view.planUsedPercent}% used`;
}

/** One-line transparency footer: when it last looked and on what. */
export function doppelFooter(view: DoppelView, now: number): string {
  if (!view.harness) return "no harness installed";
  const parts: string[] = [];
  const last = view.lastRun;
  if (!last) {
    parts.push("first check after your next finished turn");
  } else if (last.outcome === "failed") {
    parts.push(`last check failed ${doppelAge(last.atMs, now)} ago`);
  } else {
    const age = doppelAge(last.atMs, now);
    parts.push(age === "now" ? "checked just now" : `checked ${age} ago`);
  }
  if (view.model) parts.push(view.model);
  return parts.join(" · ");
}

/** Why something did not start, phrased for an inline hint. */
export function doppelSkipLabel(skip: DoppelRunSkip): string {
  switch (skip) {
    case "already_running":
      return "Doppel is already working on this project — try again in a moment";
    case "no_harness":
      return "no harness (Claude Code, Codex or OpenCode) is installed";
    case "disabled":
      return "Doppel is turned off";
    case "daily_cap":
      return "today's budget for this project is used up";
    case "paused":
      return "Doppel is paused for this project";
    case "nothing_new":
      return "nothing new to check";
    case "plan_nearly_used":
      return "your plan is nearly used up, so Doppel is holding back";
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

export function __resetDoppelForTests(): void {
  setViews(reconcile({}));
  setInbox(CLOSED_INBOX);
  listening = undefined;
}

export function __setDoppelViewForTests(view: DoppelView): void {
  setViews(view.projectSlug, reconcile(view));
}
