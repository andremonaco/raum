/**
 * Outcomes: a result the owner delegated once ("Get raum 0.3.0 ready for
 * release by Friday"), which doppel keeps as a set of required checks until
 * current evidence proves every one, or the owner closes or cancels it.
 * Frontend mirror of `raum_core::doppel::outcome::{OutcomeView, Control}`.
 *
 * One list of `DoppelOutcomeView` per project, read with `doppel_outcomes`
 * for every project the chat shows (`watchDoppelOutcomes`) and read again on
 * each `doppel-changed` about it. Reading never changes anything: only the
 * owner's click sends a `Control` (`doppel_outcome_control`), with the terms
 * revision they saw. The backend says each control's receipt in the chat, so
 * nothing here says it again; a control's own result replaces the outcome
 * it changed, the rest waits for the next read.
 *
 * Nothing here merges, tags, publishes or deploys. No control does, and an
 * action string this build does not know (`doppelOutcomeControlOf`) is
 * dropped, never shown.
 */

import { createSignal, untrack } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { projectReader } from "./doppelReader";

// ── The record, as the backend sends it ─────────────────────────────────

/** Mirror of `outcome::OutcomeState`. `accepted` through `verified` are live. */
export type DoppelOutcomeState =
  | "accepted"
  | "active"
  | "waiting"
  | "paused"
  | "verified"
  | "done"
  | "closed"
  | "cancelled";
/** Mirror of `duty::Actor`. */
export type DoppelOutcomeActor = "doppel" | "developer" | "agent" | "outside";
/** Mirror of `outcome::CheckStatus`. */
export type DoppelOutcomeCheckStatus = "unknown" | "waiting" | "blocked" | "failed" | "satisfied";
/** Mirror of `outcome::PrState`. */
export type DoppelOutcomePrState = "open" | "merged" | "closed";
/** Mirror of `outcome::PreparedState`. */
export type DoppelPreparedState =
  | "starting"
  | "running"
  | "ready"
  | "invalid"
  | "failed"
  | "obsolete";
/** Mirror of `outcome::DecisionKind`. */
export type DoppelOutcomeDecisionKind =
  | "release_process"
  | "pick_candidate"
  | "wrong_base"
  | "candidate_closed"
  | "prepare"
  | "prepare_unavailable"
  | "apply_prepared"
  | "checks_failed"
  | "blocker"
  | "ship";

/** Mirror of `CheckView`: one required check and the evidence it rests on. */
export interface DoppelOutcomeCheck {
  /** `candidate`, `version`, `lockfile`, `changelog`, `ci`, `blocker:<n>`. */
  key: string;
  /** Its name in a sentence, code-made ("the version in `Cargo.toml`"). */
  label: string;
  status: DoppelOutcomeCheckStatus;
  nextActor: DoppelOutcomeActor;
  /** The evidence's one code-made line; empty before it was read. */
  text: string;
  url?: string;
  observedAtMs?: number;
  /** The commit it was read at, short. */
  at?: string;
  /** The owner took it over. */
  held: boolean;
}

/** Mirror of `CandidateView`: the release pull request followed. */
export interface DoppelOutcomeCandidate {
  number: number;
  url: string;
  headRef: string;
  base: string;
  /** Its head, short. */
  head: string;
  state: DoppelOutcomePrState;
  draft: boolean;
}

/** Mirror of `PreparedView`: a correction prepared in isolation. */
export interface DoppelOutcomePrepared {
  state: DoppelPreparedState;
  branch: string;
  /** The candidate's head it starts from, short. */
  against: string;
  commit?: string;
  worktree?: string;
  problems?: string[];
}

/** Mirror of `VerifiedView`: the proof readiness rests on. */
export interface DoppelOutcomeVerified {
  candidate: number;
  /** Short. */
  head: string;
  atMs: number;
  confirmedAtMs: number;
}

/** Mirror of `outcome::Decision`: the one question waiting for the owner. */
export interface DoppelOutcomeDecision {
  key: string;
  kind: DoppelOutcomeDecisionKind;
  text: string;
  /** Action strings that answer it (`prepare:<key>`, `bind:12`, `cancel`). */
  choices?: string[];
  askedAtMs: number;
}

/** Mirror of `outcome::Closure`: how an outcome ended. */
export interface DoppelOutcomeClosure {
  by: DoppelOutcomeActor;
  /** Every check held at the candidate's head at that moment. */
  verified: boolean;
  candidate?: number;
  /** The candidate's head, in full. */
  head?: string;
}

/** Mirror of `OutcomeView`: the one job an outcome is in the chat. */
export interface DoppelOutcomeView {
  version: string;
  blockers: string[];
  dueDate?: string;
  id: string;
  projectSlug: string;
  /** "raum 0.3.0 ready for release". */
  title: string;
  state: DoppelOutcomeState;
  /** The terms' revision, from 1; each amendment adds one. */
  revision: number;
  dueMs?: number;
  /** "Fri 18 Dec": the owner's calendar day as they said it. */
  dueLabel?: string;
  overdue: boolean;
  /** What is checked, as in the receipt. */
  scope: string;
  /** Where doppel stops. */
  stop: string;
  /** What the owner said, redacted. */
  said: string;
  candidate?: DoppelOutcomeCandidate;
  checks: DoppelOutcomeCheck[];
  prepared?: DoppelOutcomePrepared;
  nextActor: DoppelOutcomeActor;
  /** Code-made (`outcome::step_line`). */
  nextStep: string;
  nextDueMs?: number;
  blocker?: string;
  decision?: DoppelOutcomeDecision;
  verified?: DoppelOutcomeVerified;
  closure?: DoppelOutcomeClosure;
  /** The ⋯ actions it takes now (`Control::from_action`; `amend` opens the terms). */
  actions: string[];
  updatedAtMs: number;
}

/** Mirror of `outcome::Control` (`#[serde(tag = "action")]`). */
export type DoppelOutcomeControl =
  | DoppelOutcomeAmend
  | { action: "pause" }
  | { action: "resume" }
  | { action: "take_over"; check: string }
  | { action: "hand_back"; check: string }
  | { action: "allow_prepare"; key: string }
  | { action: "decline_prepare"; key: string }
  | { action: "bind"; number: number }
  | { action: "resolve_blocker"; n: number }
  | { action: "keep"; key: string }
  | { action: "cancel" }
  | { action: "close" };

/** New terms. A field left out keeps what it was; `dueDate: ""` drops the date. */
export interface DoppelOutcomeAmend {
  action: "amend";
  version?: string;
  /** `YYYY-MM-DD`, local; empty: no date. */
  dueDate?: string;
  blockers?: string[];
}

// ── Reading the record ──────────────────────────────────────────────────

/** Mirror of `OutcomeState::LIVE`. */
export const DOPPEL_OUTCOME_LIVE: readonly DoppelOutcomeState[] = [
  "accepted",
  "active",
  "waiting",
  "paused",
  "verified",
];

export const doppelOutcomeLive = (state: DoppelOutcomeState): boolean =>
  DOPPEL_OUTCOME_LIVE.includes(state);

/** An ended outcome stays in the chat this long after it last changed; its
 *  receipt stays in the thread and its record in the store. */
export const DOPPEL_OUTCOME_ENDED_SHOWN_MS = 24 * 60 * 60_000;

/** The outcomes the chat shows, oldest change first: every live one, and an
 *  ended one for a day after it ended. */
export function doppelOutcomesShown(
  list: readonly DoppelOutcomeView[],
  now: number,
): DoppelOutcomeView[] {
  return list
    .filter(
      (o) => doppelOutcomeLive(o.state) || o.updatedAtMs >= now - DOPPEL_OUTCOME_ENDED_SHOWN_MS,
    )
    .sort((a, b) => a.updatedAtMs - b.updatedAtMs);
}

const plain = (text: string) => text.replaceAll("`", "");

/** Mirror of `outcome::version_token`: `0.3.0` from `v0.3.0`, `(0.3.0)`;
 *  three numbers and an optional pre-release, nothing else. */
export function doppelOutcomeVersionToken(word: string): string | null {
  let w = word.replace(/^[^A-Za-z0-9]+|[^A-Za-z0-9]+$/g, "");
  if (w.startsWith("v") || w.startsWith("V")) w = w.slice(1);
  const dash = w.indexOf("-");
  const core = dash === -1 ? w : w.slice(0, dash);
  const pre = dash === -1 ? null : w.slice(dash + 1);
  const parts = core.split(".");
  if (parts.length !== 3 || !parts.every((p) => /^\d{1,9}$/.test(p))) return null;
  if (pre !== null && !/^[A-Za-z0-9.]{1,20}$/.test(pre)) return null;
  return w;
}

const pad = (n: number) => String(n).padStart(2, "0");

/** `YYYY-MM-DD` of a local instant. */
export function doppelOutcomeLocalDate(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** The terms as the owner can change them. */
export interface DoppelOutcomeTerms {
  version: string;
  /** `YYYY-MM-DD`, or empty for no date. */
  dueDate: string;
  blockers: string[];
}

/** The terms in force (`dueMs` is the last instant of the owner's day). */
export function doppelOutcomeTerms(o: DoppelOutcomeView): DoppelOutcomeTerms {
  return {
    version: o.version,
    dueDate: o.dueDate ?? "",
    blockers: o.blockers,
  };
}

const sameList = (a: readonly string[], b: readonly string[]) =>
  a.length === b.length && a.every((x, i) => x === b[i]);

/** What the owner typed into the terms, as an `amend` holding only what
 *  differs from `initial` (the terms they started from), or why it is not
 *  one. The backend checks it again against the revision they saw. */
export function doppelOutcomeAmend(
  initial: DoppelOutcomeTerms,
  form: { version: string; dueDate: string; blockers: string },
  now: number,
): { control: DoppelOutcomeAmend } | { error: string } {
  const control: DoppelOutcomeAmend = { action: "amend" };
  const typed = form.version.trim();
  if (typed !== initial.version) {
    const version = doppelOutcomeVersionToken(typed);
    if (!version) return { error: "Say the version as 0.3.0." };
    if (version !== initial.version) control.version = version;
  }
  const due = form.dueDate.trim();
  if (due !== initial.dueDate) {
    if (due !== "" && !/^\d{4}-\d{2}-\d{2}$/.test(due)) {
      return { error: "Pick a day, or leave it empty for no date." };
    }
    if (due !== "" && due < doppelOutcomeLocalDate(now)) return { error: "That day has passed." };
    control.dueDate = due;
  }
  const blockers = form.blockers
    .split("\n")
    .map((b) => b.trim())
    .filter((b) => b !== "");
  if (blockers.length > 5) return { error: "At most five blockers." };
  if (!sameList(blockers, initial.blockers)) control.blockers = blockers;
  if (control.version === undefined && control.dueDate === undefined && !control.blockers) {
    return { error: "That changes nothing." };
  }
  return { control };
}

/** What changed between two revisions of the terms, in a sentence's middle. */
export function doppelOutcomeTermsDiff(
  before: DoppelOutcomeView,
  after: DoppelOutcomeView,
): string[] {
  const what: string[] = [];
  const v1 = before.version;
  const v2 = after.version;
  if (v1 !== v2) what.push(`the version from ${v1 || "none"} to ${v2 || "none"}`);
  if (before.dueMs !== after.dueMs) {
    what.push(`the date from ${before.dueLabel ?? "none"} to ${after.dueLabel ?? "none"}`);
  }
  if (!sameList(before.blockers, after.blockers)) {
    what.push("the agreed blockers");
  }
  return what;
}

/** A change of terms seen while the chat was open. */
export interface DoppelOutcomeTermsChange {
  from: number;
  to: number;
  what: string[];
}

function andList(parts: readonly string[]): string {
  if (parts.length <= 1) return parts[0] ?? "";
  return `${parts.slice(0, -1).join(", ")} and ${parts.at(-1)}`;
}

/** What the job says about changed terms: only evidence read under the
 *  current revision counts toward ready (`outcome::all_hold`). */
export function doppelOutcomeTermsLine(
  o: Pick<DoppelOutcomeView, "revision">,
  change: DoppelOutcomeTermsChange | undefined,
): string | null {
  if (o.revision <= 1) return null;
  const what = change?.to === o.revision ? change.what : [];
  const head =
    what.length > 0
      ? `Terms changed: ${andList(what)}.`
      : `Terms changed (revision ${o.revision}).`;
  return `${head} Only evidence read under these terms counts toward ready.`;
}

// ── Where it stands ─────────────────────────────────────────────────────

/** How a job's state shows: the chat's job tones, and paused. */
export type DoppelOutcomeTone = "working" | "needs" | "waiting" | "paused" | "done" | "closed";

/** Who acts next, in a sentence. GitHub is where every outside read of a
 *  release comes from (the pull request and its checks). */
export const DOPPEL_OUTCOME_ACTOR: Record<DoppelOutcomeActor, string> = {
  doppel: "doppel",
  developer: "you",
  agent: "an agent",
  outside: "GitHub",
};

/** It waits for the owner: a question other than "ready, merging is yours",
 *  or a next step that is theirs. */
export function doppelOutcomeNeeds(o: DoppelOutcomeView): boolean {
  if (!doppelOutcomeLive(o.state) || o.state === "paused" || o.state === "verified") return false;
  return (o.decision != null && o.decision.kind !== "ship") || o.nextActor === "developer";
}

/** The state's word beside the title. Closing without proof never reads as
 *  done: it stays apart from a verified completion. */
export function doppelOutcomeStatus(o: DoppelOutcomeView): {
  tone: DoppelOutcomeTone;
  label: string;
} {
  const verified = o.closure?.verified === true;
  switch (o.state) {
    case "paused":
      return { tone: "paused", label: "Paused" };
    case "verified":
      return { tone: "done", label: "Ready" };
    case "done":
      return verified
        ? { tone: "done", label: "Done" }
        : { tone: "closed", label: "Merged, not verified" };
    case "closed":
      return verified
        ? { tone: "done", label: "Closed, verified" }
        : { tone: "closed", label: "Closed, not verified" };
    case "cancelled":
      return { tone: "closed", label: "Cancelled" };
    default:
      break;
  }
  if (doppelOutcomeNeeds(o)) return { tone: "needs", label: "Needs you" };
  if (o.state === "accepted" || o.state === "active" || o.nextActor === "doppel") {
    return { tone: "working", label: "Working" };
  }
  return { tone: "waiting", label: `Waiting on ${DOPPEL_OUTCOME_ACTOR[o.nextActor]}` };
}

/** "at 14:20", "tomorrow at 09:00", "Mon 21 Dec at 09:00". */
export function doppelOutcomeWhen(atMs: number, now: number): string {
  const d = new Date(atMs);
  const clock = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  const day = (ms: number) => {
    const x = new Date(ms);
    return new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  };
  const days = Math.round((day(atMs) - day(now)) / 86_400_000);
  if (days === 0) return `at ${clock}`;
  if (days === 1) return `tomorrow at ${clock}`;
  const label = `${WEEKDAYS[d.getDay()]} ${d.getDate()} ${MONTHS[d.getMonth()]}`;
  return `${label} at ${clock}`;
}

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** Who acts next and when doppel looks again, for a live outcome. */
export function doppelOutcomeNextLine(o: DoppelOutcomeView, now: number): string | null {
  if (!doppelOutcomeLive(o.state)) return null;
  if (o.state === "paused") {
    return "Paused: I read nothing and start nothing for it until you resume it.";
  }
  const next = o.state === "verified" ? o.nextStep : `Next: ${o.nextStep}`;
  if (o.nextDueMs == null || o.nextDueMs <= now) return next;
  return `${next} I look again ${doppelOutcomeWhen(o.nextDueMs, now)}.`;
}

/** What holds the next step back, when it is not the question itself. */
export function doppelOutcomeHeldBack(o: DoppelOutcomeView): string | null {
  if (!doppelOutcomeLive(o.state) || o.state === "paused" || !o.blocker) return null;
  return o.blocker === o.decision?.text ? null : o.blocker;
}

/** How an ended outcome ended. */
export function doppelOutcomeClosureLine(o: DoppelOutcomeView): string | null {
  const c = o.closure;
  if (!c || doppelOutcomeLive(o.state)) return null;
  const pr = c.candidate != null ? `#${c.candidate}` : "the release pull request";
  const at = c.head ? ` at ${c.head.slice(0, 7)}` : "";
  switch (o.state) {
    case "done":
      return c.verified
        ? `${pr} was merged${at}, the commit I had verified.`
        : `${pr} was merged before every check held, so it ended not verified.`;
    case "closed":
      return c.verified
        ? `You closed it while it was ready${at}.`
        : "You closed it without verification: it was not proven ready.";
    case "cancelled":
      return "You cancelled it. A session already running in its worktree may finish.";
    default:
      return null;
  }
}

/** A check's status, in a word, and its mark. */
export const DOPPEL_OUTCOME_CHECK: Record<
  DoppelOutcomeCheckStatus,
  { word: string; mark: string }
> = {
  satisfied: { word: "holds", mark: "✓" },
  failed: { word: "does not hold", mark: "✗" },
  waiting: { word: "waiting", mark: "…" },
  blocked: { word: "blocked", mark: "!" },
  unknown: { word: "not known", mark: "?" },
};

/** Where the release pull request stands, after its number:
 *  "`release/v0.3.0` into `main` at abc1234, a draft". */
export function doppelOutcomeCandidateWhere(c: DoppelOutcomeCandidate): string {
  const state =
    c.state === "merged"
      ? ", merged"
      : c.state === "closed"
        ? ", closed without merging"
        : c.draft
          ? ", a draft"
          : "";
  return `\`${c.headRef}\` into \`${c.base}\` at ${c.head}${state}`;
}

const PREPARED_WORDS: Record<DoppelPreparedState, string> = {
  starting: "being set up",
  running: "being prepared",
  ready: "ready and checked by code; nothing was pushed",
  invalid: "not right",
  failed: "failed",
  obsolete: "kept with its own target, since the terms or the pull request changed",
};

/** doppel's correction, in a line: its own branch, never the release branch. */
export function doppelOutcomePreparedLine(p: DoppelOutcomePrepared): string {
  const commit = p.commit ? `, commit ${p.commit}` : "";
  const problems = p.problems && p.problems.length > 0 ? `: ${p.problems.join("; ")}` : "";
  return `My correction on \`${p.branch}\` from ${p.against}${commit} is ${PREPARED_WORDS[p.state]}${problems}.`;
}

/** The proof, in a line. */
export function doppelOutcomeVerifiedLine(v: DoppelOutcomeVerified, now: number): string {
  return `Verified at ${v.head} on #${v.candidate}; last confirmed ${doppelOutcomeWhen(v.confirmedAtMs, now)}.`;
}

// ── What the owner can do ───────────────────────────────────────────────

const unsigned = (arg: string, max: number): number | null => {
  if (!/^\+?\d+$/.test(arg)) return null;
  const n = Number(arg);
  return Number.isSafeInteger(n) && n <= max ? n : null;
};

/** Mirror of `Control::from_action`: a job's action string as a control,
 *  `null` for anything else (`amend` carries terms, so it is none; nor is
 *  anything this build does not know, such as a merge). */
export function doppelOutcomeControlOf(action: string): DoppelOutcomeControl | null {
  const at = action.indexOf(":");
  const verb = at === -1 ? action : action.slice(0, at);
  const arg = at === -1 ? "" : action.slice(at + 1);
  if (arg === "") {
    switch (verb) {
      case "pause":
      case "resume":
      case "cancel":
      case "close":
        return { action: verb };
      default:
        return null;
    }
  }
  switch (verb) {
    case "take_over":
      return { action: "take_over", check: arg };
    case "hand_back":
      return { action: "hand_back", check: arg };
    case "prepare":
      return { action: "allow_prepare", key: arg };
    case "decline":
      return { action: "decline_prepare", key: arg };
    case "keep":
      return { action: "keep", key: arg };
    case "bind": {
      const number = unsigned(arg, Number.MAX_SAFE_INTEGER);
      return number === null ? null : { action: "bind", number };
    }
    case "resolve": {
      const n = unsigned(arg, 0xffff_ffff);
      return n === null ? null : { action: "resolve_blocker", n };
    }
    default:
      return null;
  }
}

/** A check's name, without code marks, for a button or a menu. */
function checkName(o: DoppelOutcomeView, key: string): string {
  return plain(o.checks.find((c) => c.key === key)?.label ?? key);
}

/** What a failed click tried, for "Could not …". */
export const DOPPEL_OUTCOME_WHAT: Record<DoppelOutcomeControl["action"], string> = {
  amend: "change the terms",
  pause: "pause it",
  resume: "resume it",
  take_over: "take it over",
  hand_back: "hand it back",
  allow_prepare: "allow the correction",
  decline_prepare: "record your answer",
  bind: "pick that pull request",
  resolve_blocker: "mark it settled",
  keep: "keep waiting",
  cancel: "cancel it",
  close: "close it",
};

/** A control's words in the ⋯ menu. */
export function doppelOutcomeMenuLabel(o: DoppelOutcomeView, c: DoppelOutcomeControl): string {
  switch (c.action) {
    case "amend":
      return "Change the terms…";
    case "pause":
      return "Pause";
    case "resume":
      return "Resume";
    case "take_over":
      return `Take over ${checkName(o, c.check)}`;
    case "hand_back":
      return `Hand back ${checkName(o, c.check)}`;
    case "allow_prepare":
      return "Prepare the correction";
    case "decline_prepare":
      return "No, I change the files myself";
    case "bind":
      return `The release pull request is #${c.number}`;
    case "resolve_blocker":
      return `Settled: ${checkName(o, `blocker:${c.n}`)}`;
    case "keep":
      return "Keep waiting";
    case "close":
      return o.state === "verified" ? "Close: it is ready" : "Close without verifying";
    case "cancel":
      return "Cancel this outcome";
  }
}

/** A control's words as an answer under the question. */
function choiceLabel(c: DoppelOutcomeControl): string {
  switch (c.action) {
    case "allow_prepare":
      return "Prepare it";
    case "decline_prepare":
      return "I'll change them";
    case "bind":
      return `#${c.number}`;
    case "resolve_blocker":
      return "It's settled";
    case "keep":
      return "Keep waiting";
    case "cancel":
      return "Cancel it";
    default:
      return c.action;
  }
}

/** The answers the question suggests; cancelling or declining never is. */
const SUGGESTED: ReadonlySet<DoppelOutcomeControl["action"]> = new Set([
  "allow_prepare",
  "keep",
  "resolve_blocker",
]);

export interface DoppelOutcomeChoice {
  action: string;
  control: DoppelOutcomeControl;
  label: string;
  primary: boolean;
}

/** The answers under the question waiting for the owner, in its order. */
export function doppelOutcomeChoices(o: DoppelOutcomeView): DoppelOutcomeChoice[] {
  if (!doppelOutcomeLive(o.state) || o.state === "paused" || !o.decision) return [];
  return (o.decision.choices ?? []).flatMap((action) => {
    const control = doppelOutcomeControlOf(action);
    if (!control) return [];
    const primary = SUGGESTED.has(control.action);
    return [{ action, control, label: choiceLabel(control), primary }];
  });
}

export interface DoppelOutcomeMenuItem {
  action: string;
  /** `amend` opens the terms; the rest is sent as it is. */
  control: DoppelOutcomeControl | { action: "amend" };
  label: string;
}

/** The ⋯ menu, in groups: the terms and pausing, the checks the owner can
 *  take over or hand back, then closing and cancelling. The question's own
 *  answers are under it, not here. */
export function doppelOutcomeMenu(o: DoppelOutcomeView): DoppelOutcomeMenuItem[][] {
  if (!doppelOutcomeLive(o.state)) return [];
  const answers = new Set(o.decision?.choices ?? []);
  const terms: DoppelOutcomeMenuItem[] = [];
  const checks: DoppelOutcomeMenuItem[] = [];
  const end: DoppelOutcomeMenuItem[] = [];
  for (const action of o.actions) {
    if (answers.has(action)) continue;
    const control: DoppelOutcomeMenuItem["control"] | null =
      action === "amend" ? { action: "amend" } : doppelOutcomeControlOf(action);
    if (!control) continue;
    const item = { action, control, label: doppelOutcomeMenuLabel(o, control) };
    switch (control.action) {
      case "amend":
      case "pause":
      case "resume":
        terms.push(item);
        break;
      case "take_over":
      case "hand_back":
        checks.push(item);
        break;
      case "close":
      case "cancel":
        end.push(item);
        break;
      default:
        terms.push(item);
    }
  }
  return [terms, checks, end].filter((g) => g.length > 0);
}

// ── State ───────────────────────────────────────────────────────────────

const [lists, setLists] = createStore<Record<string, DoppelOutcomeView[]>>({});
const [pending, setPending] = createSignal<ReadonlySet<string>>(new Set());
const [changes, setChanges] = createSignal<Readonly<Record<string, DoppelOutcomeTermsChange>>>({});
const NONE: readonly DoppelOutcomeView[] = [];

/** The outcomes of `slug`, once read. */
export const doppelOutcomes = (slug: string): readonly DoppelOutcomeView[] => lists[slug] ?? NONE;

/** Outcome `id` of `slug`. */
export const doppelOutcome = (slug: string, id: string): DoppelOutcomeView | undefined =>
  lists[slug]?.find((o) => o.id === id);

/** A control of outcome `id` is on its way: its buttons wait. */
export const doppelOutcomePending = (id: string): boolean => pending().has(id);

/** The change of terms seen for outcome `id` while the chat was open. */
export const doppelOutcomeTermsChange = (id: string): DoppelOutcomeTermsChange | undefined =>
  changes()[id];

/** Take `list` as `slug`'s outcomes, noting each change of terms first
 *  (reconcile updates the shown records in place). */
function apply(slug: string, list: readonly DoppelOutcomeView[]): void {
  if (!Array.isArray(list)) return;
  const before = untrack(() => lists[slug]);
  if (before) {
    let noted: Record<string, DoppelOutcomeTermsChange> | null = null;
    for (const o of list) {
      const prior = before.find((b) => b.id === o.id);
      if (prior && o.revision > prior.revision) {
        noted ??= { ...untrack(changes) };
        noted[o.id] = {
          from: prior.revision,
          to: o.revision,
          what: doppelOutcomeTermsDiff(prior, o),
        };
      }
    }
    if (noted) setChanges(noted);
  }
  setLists(slug, reconcile([...list], { key: "id" }));
}

const reader = projectReader<DoppelOutcomeView[]>("doppel_outcomes", apply);
export const refreshDoppelOutcomes = reader.refresh;
export const watchDoppelOutcomes = reader.watch;

/** The owner's control of `o`, at the terms revision they saw. Throws the
 *  reason the backend gave (a stale revision, an ended outcome); the chat
 *  tells the receipt itself. */
export async function controlDoppelOutcome(
  slug: string,
  o: Pick<DoppelOutcomeView, "id" | "revision">,
  control: DoppelOutcomeControl,
): Promise<DoppelOutcomeView> {
  if (pending().has(o.id)) throw new Error("your last answer is still on its way");
  setPending((cur) => new Set(cur).add(o.id));
  try {
    const got = await invoke<DoppelOutcomeView>("doppel_outcome_control", {
      projectSlug: slug,
      id: o.id,
      revision: o.revision,
      control,
    });
    reader.supersede(slug);
    if (got?.id) {
      const list = lists[slug] ?? [];
      const known = list.some((x) => x.id === got.id);
      apply(slug, known ? list.map((x) => (x.id === got.id ? got : x)) : [...list, got]);
    }
    return got;
  } finally {
    setPending((cur) => {
      const next = new Set(cur);
      next.delete(o.id);
      return next;
    });
  }
}

export function __resetDoppelOutcomesForTests(): void {
  setLists(reconcile({}));
  setPending(new Set<string>());
  setChanges({});
  reader.reset();
}

export function __setDoppelOutcomesForTests(
  slug: string,
  list: readonly DoppelOutcomeView[],
): void {
  reader.supersede(slug);
  apply(slug, list);
}
