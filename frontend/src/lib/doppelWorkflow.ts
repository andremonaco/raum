/**
 * What doppel learned from the owner's own work in a project: recurring
 * work it asked to take over (a CI workflow's failures to investigate) and
 * how detailed its replies are. Frontend mirror of
 * `src-tauri/src/commands/doppel/workflow.rs`.
 *
 * One `DoppelWorkflowView` per project, read with `doppel_workflow_view` for
 * every project something on screen shows (`watchDoppelWorkflow`) and read
 * again on each `doppel-changed` about it. Only the owner's click changes
 * anything: an answer to a responsibility, at the revision they saw
 * (`doppel_workflow_answer`), or a reply detail change
 * (`doppel_reply_detail`). The backend tells every answer in the chat, so
 * nothing here says it again; an answer's own result replaces what it
 * answered, the rest waits for the next read.
 */

import { createSignal } from "solid-js";
import { createStore, reconcile } from "solid-js/store";
import { invoke } from "@tauri-apps/api/core";
import { projectReader } from "./doppelReader";

import { type AgentKind, kindDisplayLabel } from "./agentKind";

/** Mirror of `raum_core::doppel::workflow::Status`. */
export type DoppelResponsibilityStatus =
  | "offered"
  | "active"
  | "declined"
  | "stopped"
  | "forgotten"
  | "withdrawn";
/** Mirror of `raum_core::doppel::workflow::ResponsibilityAction`. */
export type DoppelResponsibilityAction =
  | "adopt"
  | "decline"
  | "stop"
  | "reopen"
  | "undo"
  | "forget";
/** Mirror of `raum_core::doppel::workflow::RunState`. */
export type DoppelWorkflowRunState =
  | "reserved"
  | "started"
  | "handed_off"
  | "withheld"
  | "followed"
  | "left"
  | "finished"
  | "cancelled"
  | "skipped";
/** Mirror of `raum_core::doppel::workflow::Disposition`. */
export type DoppelExampleDisposition =
  | "eligible"
  | "offered"
  | "adopted"
  | "declined"
  | "forgotten"
  | "withdrawn";
/** Mirror of `raum_core::doppel::learning::ReplyDetail`. */
export type DoppelReplyDetail = "concise" | "detailed";
/** Mirror of `raum_core::doppel::learning::ReplySource`. */
export type DoppelReplySource = "project" | "habit" | "correction" | "shared";

/** Mirror of `commands::doppel::learning::CitedView`: one thing the owner
 *  did that something rests on, their own words redacted. */
export interface DoppelCited {
  /** `P12`, `S3`, `E40`. */
  id: string;
  /** 0 when the row is no longer kept. */
  atMs: number;
  kind: "prompt" | "message" | "click";
  harness?: AgentKind;
  /** "(no longer kept)" when the row aged out. */
  text: string;
}

/** One failure the owner had investigated, as a question shows it. */
export interface DoppelWorkflowExample {
  incidentId: string;
  failedAtMs: number;
  runId: number;
  url: string;
  /** The first seven characters. */
  commit: string;
  /** The investigation's decision: `fix`, `ask`, `unfounded`. */
  verdict: string;
  disposition: DoppelExampleDisposition;
  /** The owner's request that started it. */
  request: DoppelCited | null;
  itemId: string;
}

/** What an accepted responsibility did about one later failure. */
export interface DoppelWorkflowRun {
  /** The failure's condition duty. */
  incidentId: string;
  state: DoppelWorkflowRunState;
  itemId: string | null;
  decisionId: string | null;
  /** Why it did not investigate, when it did not. */
  note: string | null;
  atMs: number;
}

/** One change of a responsibility: its receipt. */
export interface DoppelTransition {
  /** `offer`, `withdraw` (code), or an action. */
  action: string;
  /** The owner's click, not code. */
  owner: boolean;
  from: DoppelResponsibilityStatus | null;
  to: DoppelResponsibilityStatus;
  atMs: number;
  revision: number;
}

/** Mirror of `ResponsibilityView`. */
export interface DoppelResponsibility {
  id: string;
  workflow: string;
  branch: string;
  repo: string;
  status: DoppelResponsibilityStatus;
  /** What an answer names: the one the owner saw. */
  revision: number;
  question: string;
  /** The chat message that asks it: its buttons go there. */
  messageSeq: number | null;
  actions: DoppelResponsibilityAction[];
  activeSinceMs: number | null;
  examples: DoppelWorkflowExample[];
  history: DoppelTransition[];
  runs: DoppelWorkflowRun[];
}

/** Mirror of `ReplyView`: what applies to doppel's replies in a project. */
export interface DoppelReplyView {
  /** In force here now, and where it comes from. */
  detail: DoppelReplyDetail | null;
  source: DoppelReplySource | null;
  /** The owner's own choice for this project. */
  project: DoppelReplyDetail | null;
  /** What this project's remarks settle, and the remarks. */
  learned: DoppelReplyDetail | null;
  learnedKind: "habit" | "correction" | null;
  evidence: DoppelCited[];
  /** The owner's choice for every project: the choice alone. */
  shared: DoppelReplyDetail | null;
  /** This project's habit could be used in every project. */
  suggestShare: DoppelReplyDetail | null;
}

export interface DoppelWorkflowView {
  responsibilities: DoppelResponsibility[];
  reply: DoppelReplyView;
}

/** Mirror of `ReplyChange`. */
export type DoppelReplyChange =
  | { action: "project"; detail: DoppelReplyDetail | null }
  | { action: "forget" }
  | { action: "share"; detail: DoppelReplyDetail }
  | { action: "unshare" };

// ── State ───────────────────────────────────────────────────────────────

const [views, setViews] = createStore<Record<string, DoppelWorkflowView>>({});
const [pending, setPending] = createSignal<ReadonlySet<string>>(new Set());

/** What doppel learned in `slug`, once read. */
export const doppelWorkflow = (slug: string): DoppelWorkflowView | undefined => views[slug];

/** An answer to responsibility `id` is on its way: its buttons wait. */
export const doppelWorkflowPending = (id: string): boolean => pending().has(id);

const reader = projectReader<DoppelWorkflowView>("doppel_workflow_view", (slug, view) =>
  setViews(slug, reconcile(view)),
);
export const refreshDoppelWorkflow = reader.refresh;
export const watchDoppelWorkflow = reader.watch;

/** The owner's click on `r`, at the revision they saw. Throws the reason the
 *  backend gave (a stale revision, a question gone); the chat tells the
 *  answer itself. */
export async function answerDoppelResponsibility(
  slug: string,
  r: Pick<DoppelResponsibility, "id" | "revision">,
  action: DoppelResponsibilityAction,
): Promise<DoppelResponsibility> {
  if (pending().has(r.id)) throw new Error("your last answer is still on its way");
  setPending((cur) => new Set(cur).add(r.id));
  try {
    const got = await invoke<DoppelResponsibility>("doppel_workflow_answer", {
      projectSlug: slug,
      id: r.id,
      action,
      revision: r.revision,
    });
    reader.supersede(slug);
    const current = doppelWorkflow(slug);
    if (current) {
      const list = current.responsibilities;
      setViews(
        slug,
        "responsibilities",
        list.some((x) => x.id === got.id)
          ? list.map((x) => (x.id === got.id ? got : x))
          : [...list, got],
      );
    }
    return got;
  } finally {
    setPending((cur) => {
      const next = new Set(cur);
      next.delete(r.id);
      return next;
    });
  }
}

/** The owner's change of reply detail in `slug`. Sharing or unsharing
 *  changes every project, so every one shown is read again. */
export async function changeDoppelReplyDetail(
  slug: string,
  change: DoppelReplyChange,
): Promise<DoppelReplyView> {
  const reply = await invoke<DoppelReplyView>("doppel_reply_detail", {
    projectSlug: slug,
    change,
  });
  reader.supersede(slug);
  if (doppelWorkflow(slug)) setViews(slug, "reply", reconcile(reply));
  if (change.action === "share" || change.action === "unshare") {
    for (const s of reader.watched()) if (s !== slug) void refreshDoppelWorkflow(s);
  }
  return reply;
}

export function __resetDoppelWorkflowForTests(): void {
  setViews(reconcile({}));
  setPending(new Set<string>());
  reader.reset();
}

export function __setDoppelWorkflowForTests(slug: string, view: DoppelWorkflowView): void {
  reader.supersede(slug);
  setViews(slug, reconcile(view));
}

// ── What it says ────────────────────────────────────────────────────────

const plain = (name: string) => name.replaceAll("`", "");

/** "failures of `ci` on `main`", for a sentence. */
export const doppelWorkflowWhat = (r: Pick<DoppelResponsibility, "workflow" | "branch">): string =>
  `failures of \`${plain(r.workflow)}\` on \`${plain(r.branch)}\``;

/** The question's buttons (the first is the one it suggests), and the
 *  ⋯ menu's items for the rest. */
export const DOPPEL_RESPONSIBILITY_ACTION_LABEL: Record<DoppelResponsibilityAction, string> = {
  adopt: "Yes, on your own",
  decline: "No",
  stop: "Stop investigating these on your own",
  reopen: "Ask me again",
  undo: "Undo my last answer",
  forget: "Forget this pattern",
};

/** What a failed click tried, for "Could not …". */
export const DOPPEL_RESPONSIBILITY_ACTION_WHAT: Record<DoppelResponsibilityAction, string> = {
  adopt: "take it over",
  decline: "record your answer",
  stop: "stop it",
  reopen: "ask again",
  undo: "undo it",
  forget: "forget it",
};

/** Its question waits for an answer: Yes and No under it. */
export const doppelResponsibilityAsks = (r: Pick<DoppelResponsibility, "actions">): boolean =>
  r.actions.includes("adopt");

/** The ⋯ menu's actions: everything but the question's own answers. */
export const doppelResponsibilityMenu = (
  r: Pick<DoppelResponsibility, "actions">,
): DoppelResponsibilityAction[] => r.actions.filter((a) => a !== "adopt" && a !== "decline");

/** The failures it rests on that still count: a forgotten or withdrawn one
 *  is no longer shown. */
export const doppelWorkflowExamples = (
  r: Pick<DoppelResponsibility, "examples">,
): DoppelWorkflowExample[] =>
  r.examples.filter((e) => e.disposition !== "forgotten" && e.disposition !== "withdrawn");

/** What the chat pins while the question waits, in plain words. */
export const doppelResponsibilityPin = (r: Pick<DoppelResponsibility, "workflow" | "branch">) =>
  `Investigate failures of ${plain(r.workflow)} on ${plain(r.branch)} on my own?`;

/** The responsibility whose question is message `seq`. */
export function doppelResponsibilityAsked(
  view: DoppelWorkflowView | undefined,
  seq: number,
): DoppelResponsibility | undefined {
  return view?.responsibilities.find((r) => r.messageSeq === seq);
}

/** The responsibility that acted on a job's failure, with what it did there
 *  (the newest run on its card or its failure's condition). */
export function doppelResponsibilityOfJob(
  view: DoppelWorkflowView | undefined,
  job: { id: string; item?: { id: string }; duty?: { id: string } },
): { responsibility: DoppelResponsibility; run: DoppelWorkflowRun } | undefined {
  const itemId = job.item?.id;
  const dutyId = job.duty?.id ?? (job.id.startsWith("d:") ? job.id.slice(2) : undefined);
  let found: { responsibility: DoppelResponsibility; run: DoppelWorkflowRun } | undefined;
  for (const responsibility of view?.responsibilities ?? []) {
    for (const run of responsibility.runs) {
      const hit =
        (itemId !== undefined && run.itemId === itemId) ||
        (dutyId !== undefined && run.incidentId === dutyId);
      if (hit && (!found || run.atMs > found.run.atMs)) found = { responsibility, run };
    }
  }
  return found;
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** "3 Dec", with the year when it is another one. */
export function doppelWorkflowDay(atMs: number, now: number): string {
  const d = new Date(atMs);
  const day = `${d.getDate()} ${MONTHS[d.getMonth()]}`;
  return d.getFullYear() === new Date(now).getFullYear() ? day : `${day} ${d.getFullYear()}`;
}

/** Where a responsibility stands, as its project's settings say it. */
export function doppelResponsibilityState(r: DoppelResponsibility, now: number): string {
  switch (r.status) {
    case "offered":
      return "waiting for your answer in the chat";
    case "active":
      return r.activeSinceMs
        ? `investigates new failures on its own since ${doppelWorkflowDay(r.activeSinceMs, now)}`
        : "investigates new failures on its own";
    case "declined":
      return "you said no; it does not ask again unless you reopen it";
    case "stopped":
      return "you stopped it; it does not ask again unless you reopen it";
    case "forgotten":
      return "forgotten, with its examples";
    case "withdrawn":
      return "taken back: what it rested on no longer holds";
  }
}

/** The answer the question got, under it in the chat. */
export function doppelResponsibilityAnswer(r: DoppelResponsibility): string | undefined {
  switch (r.status) {
    case "active":
      return "You said yes: its new failures are investigated on their own, up to the decision.";
    case "declined":
      return "You said no.";
    case "stopped":
      return "You stopped it.";
    case "forgotten":
      return "You said to forget it.";
    default:
      return undefined;
  }
}

/** What a responsibility did about the failure a job is about. */
export function doppelWorkflowRunLine(r: DoppelResponsibility, run: DoppelWorkflowRun): string {
  const why = (note: string | null, fallback: string) =>
    (note ?? fallback).trim().replace(/[.\s]+$/, "");
  switch (run.state) {
    case "reserved":
    case "started":
      return `Investigating on its own, as you accepted for ${doppelWorkflowWhat(r)}.`;
    case "finished":
      return `Investigated on its own, as you accepted for ${doppelWorkflowWhat(r)}. Nothing is fixed from it, and the failure stays open until CI passes.`;
    case "handed_off":
      return "Investigations wait for your click here, so this one is yours to start.";
    case "withheld":
      return "Not investigated: investigations are switched off here.";
    case "followed":
      return `Not investigated again: ${why(run.note, "other work covers it")}.`;
    case "left":
      return "Not investigated: you turned this report down before.";
    case "cancelled":
      return "Not investigated: you stopped it before it started.";
    case "skipped":
      return `Not investigated: ${why(run.note, "it could not start; it is yours to start")}.`;
  }
}

/** What it did about one later failure, short, as its project's settings
 *  list it; a note says why it did not investigate. */
export function doppelWorkflowRunState(run: DoppelWorkflowRun): string {
  const label: Record<DoppelWorkflowRunState, string> = {
    reserved: "about to investigate",
    started: "investigating",
    finished: "investigated; the decision is on the failure",
    handed_off: "left with you: investigations wait for your click",
    withheld: "not investigated: investigations are off",
    followed: "not investigated again",
    left: "not investigated: you turned it down before",
    cancelled: "stopped before it started",
    skipped: "not investigated",
  };
  const note = run.state === "followed" || run.state === "skipped" ? run.note?.trim() : undefined;
  return note ? `${label[run.state]}: ${note.replace(/[.\s]+$/, "")}` : label[run.state];
}

/** An investigation's decision, in words (`workflow::verdict_words`). */
export function doppelVerdictWords(verdict: string): string {
  switch (verdict) {
    case "fix":
      return "worth fixing";
    case "ask":
      return "a question for you";
    case "unfounded":
      return "not a real problem";
    default:
      return "no decision";
  }
}

/** What the owner did, as evidence lists it. */
export function doppelCitedLine(c: DoppelCited): string {
  if (c.atMs === 0) return c.text;
  switch (c.kind) {
    case "click":
      return "you clicked Investigate";
    case "message":
      return `you wrote “${c.text}”`;
    case "prompt":
      return `you told ${c.harness ? kindDisplayLabel(c.harness) : "an agent"} “${c.text}”`;
  }
}

export const DOPPEL_REPLY_DETAIL_LABEL: Record<DoppelReplyDetail, string> = {
  concise: "concise",
  detailed: "detailed",
};

/** Where the reply detail in force comes from. */
const REPLY_SOURCE: Record<DoppelReplySource, string> = {
  project: "you chose it for this project",
  habit: "learned from what you said here",
  correction: "your latest remark here",
  shared: "your choice for every project",
};

/** The line that says how doppel replies in a project, and why. */
export function doppelReplyLine(reply: DoppelReplyView): string {
  if (!reply.detail) return "As each answer needs: nothing settled yet.";
  const what = reply.detail === "concise" ? "Concise replies" : "Detailed replies";
  return reply.source ? `${what}: ${REPLY_SOURCE[reply.source]}.` : `${what}.`;
}

/** What could be used in every project from here: the habit doppel
 *  suggests, else the owner's own choice here when it differs. */
export function doppelReplyShareable(reply: DoppelReplyView): DoppelReplyDetail | null {
  if (reply.suggestShare) return reply.suggestShare;
  return reply.project && reply.project !== reply.shared ? reply.project : null;
}
