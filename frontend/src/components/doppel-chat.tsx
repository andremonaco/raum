/**
 * doppel's chat: the whole of doppel's space, shown in place of the grid from
 * the face in the top row, the `open-doppel` shortcut or a toast. One
 * conversation, the way a messenger shows one: you write on the right,
 * doppel on the left, in a column of reading width. While the space is
 * shown, doppel's panel takes the left sidebar in place of the worktrees:
 * doppel itself, large and alive, what waits for you, the projects it speaks
 * for (a click shows one alone) and what it can do. With the sidebar
 * collapsed or hidden, a header and a pinned line say the same in short.
 *
 * It is bubbles only, back and forth: no suggestions, and no buttons except
 * the answers under a question doppel asks (Allow / Not this one). Everything doppel has to say is a message in it: what it
 * wrote, a card it raised (what can be done about it is in the quiet ⋯ menu
 * beside the message), a question it needs answered (a health check to allow, a watch the
 * repository asks to run), the last "while you were away" briefing, and once
 * what it costs. What still waits for you is pinned above the conversation,
 * so an old card is one click away however long the chat got.
 *
 * It is one chat for every project doppel watches: each run of messages
 * says whose it is in the project's colour, and what you write goes to the
 * project you name with `@`, else to the active one. To read one project,
 * the chat shows it alone (`doppelChatProject`), and what you write goes
 * there.
 *
 * Nothing is configured here: every setting, per project too, is in
 * Settings → doppel.
 */

import {
  type Component,
  For,
  type JSX,
  Match,
  Show,
  Switch,
  batch,
  createEffect,
  createMemo,
  createSignal,
  on,
  onCleanup,
  onMount,
} from "solid-js";
import { Dynamic, Portal } from "solid-js/web";
import { openUrl } from "@tauri-apps/plugin-opener";

import type { ProjectListItem } from "../stores/projectStore";
import { kindDisplayLabel } from "../lib/agentKind";
import {
  DOPPEL_KIND_LABEL,
  type DoppelAction,
  type DoppelBriefing,
  type DoppelEntry,
  type DoppelJob,
  type DoppelJobState,
  type DoppelPr,
  type DoppelCheckQuestion,
  type DoppelDismissReason,
  type DoppelItem,
  type DoppelSource,
  type DoppelUsageMeter,
  type DoppelView,
  answerDoppelChecks,
  closeDoppelInbox,
  dismissDoppelItem,
  doppelActionStarted,
  doppelActions,
  doppelActivity,
  doppelActivityPhrase,
  doppelAge,
  doppelCheckParts,
  doppelChecksAsk,
  doppelChecksHeading,
  doppelBriefing,
  doppelBriefingSummary,
  doppelClock,
  doppelClosedLabel,
  doppelDay,
  doppelDraft,
  doppelEntrySide,
  doppelEvidenceUrl,
  doppelJobState,
  doppelJobStateLabel,
  doppelJobTitle,
  doppelGettingToKnow,
  doppelHydration,
  doppelInline,
  doppelIntroRead,
  doppelLaunchPrompt,
  doppelMood,
  doppelMeter,
  doppelPrStatus,
  doppelPresence,
  doppelReceipt,
  doppelRecommendation,
  doppelFixQuestion,
  doppelDutyFixQuestion,
  declineDoppelFix,
  doppelSkipLabel,
  doppelStage,
  doppelStatusLine,
  doppelTimeline,
  DOPPEL_ACTION_COST,
  DOPPEL_ACTION_LABEL,
  doppelActionNote,
  doppelActionTitle,
  DOPPEL_CAPABILITY_LABEL,
  type DoppelCapability,
  type DoppelPermissionOffer,
  type DoppelSituationQuestion,
  doppelSituationAnswer,
  type DoppelTextApproval,
  answerDoppelTextApproval,
  setDoppelPermission,
  loadDoppelFixPrompt,
  answerDoppelPublish,
  doppelPublishQuestion,
  performDoppelAction,
  leaveOutDoppelCheck,
  markDoppelIntroRead,
  markDoppelSeen,
  restoreDoppelItem,
  sendToDoppel,
  confirmDoppelEffect,
  type DoppelEffect,
  type DoppelEffectChoice,
  type DoppelMessage,
  type DoppelMessageAction,
  type DoppelThreadPage,
  doppelDestination,
  doppelMentionedProject,
  doppelMessageActions,
  doppelMessageDuty,
  doppelDutySettle,
  actDoppelDuty,
  doppelLogSamples,
  type DoppelDuty,
  loadDoppelThreadPage,
  retryDoppelMessage,
  undoDoppelEffect,
  doppelMergeLine,
  type DoppelMergeLine,
  undoDoppelMerges,
  setDoppelDraft,
  setDoppelSourceConsent,
  showDoppelSession,
  snoozeDoppelItem,
} from "../lib/doppel";
import { writePendingText } from "../lib/sessionReference";
import {
  askDoppelRail,
  doppelChatProject,
  doppelRailHost,
  showDoppelProject,
} from "../lib/doppelSpace";
import { openSettingsSection } from "../lib/settingsNav";
import { DoppelFigure } from "./doppel-figure";
import { DoppelSamples, type DoppelSamplesShown } from "./doppel-samples";
import {
  DoppelBriefingView,
  DoppelDisclaimer,
  DoppelElapsed,
  DoppelMoreGlyph as MoreGlyph,
  DoppelPreviewTag,
  doppelReason,
  doppelTry,
} from "./doppel-parts";
import {
  CheckIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  LoaderIcon,
  TriangleAlertIcon,
} from "./icons";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "./ui/dropdown-menu";
import { DoppelLifecycleSetup } from "./doppel-lifecycle";
import {
  doppelResponsibilityAnswer,
  doppelResponsibilityAsked,
  doppelResponsibilityAsks,
  doppelResponsibilityMenu,
  doppelResponsibilityOfJob,
  doppelResponsibilityPin,
  doppelWorkflow,
  doppelWorkflowPending,
  watchDoppelWorkflow,
} from "../lib/doppelWorkflow";
import {
  DoppelWorkflowEvidence,
  DoppelWorkflowJobNote,
  DoppelWorkflowMenuItems,
  doppelWorkflowAbout,
  doppelWorkflowChoices,
  doppelWorkflowHasMenu,
} from "./doppel-workflow";
import { DoppelOutcomeJobs } from "./doppel-outcome";
import "./doppel-chat.css";

/** Messages from the same side this close together read as one run. */
const RUN_MS = 5 * 60_000;
/** How far from the end still counts as reading the newest message. */
const NEAR_END_PX = 64;
/** This close to the top, the previous page of the conversation loads. */
const NEAR_TOP_PX = 40;
/** Messages a page holds. */
const PAGE = 40;

/** What doppel does, as its panel says it: one line each, in the order the
 *  work goes. Nothing here is a setting; Settings → doppel holds those. */
const DOPPEL_ABILITIES: readonly { what: string; how: string }[] = [
  {
    what: "Watches",
    how: "Failing CI, reviews waiting on you, security alerts, deployments, new issues and dependency updates.",
  },
  {
    what: "Reads your sessions",
    how: "What your agents finish with, so work left half done does not get lost.",
  },
  {
    what: "Investigates",
    how: "Digs into a finding on the stronger model and reports back here.",
  },
  {
    what: "Fixes",
    how: "In a fresh worktree, never in your checkout. It opens the pull request on its own only where you let it handle the work.",
  },
  {
    what: "Does what you set",
    how: "How much it does in each stage of your work is yours to set: tell me, get it ready, handle it, or merge it.",
  },
  {
    what: "Learns",
    how: "From your clicks and replies. Tell it what to stop flagging, or @ a project to talk about it.",
  },
];

/** The usage bar's fill, in the tones of the sidebar's usage meters. */
const USAGE_FILL: Record<DoppelUsageMeter["level"], string> = {
  ok: "bg-foreground",
  warn: "bg-warning",
  over: "bg-destructive",
};

const ICON_BUTTON =
  "flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-hover hover:text-foreground focus-ring";
const LINK = "underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring";
const CODE_BLOCK =
  "max-h-80 overflow-auto whitespace-pre-wrap break-words font-mono text-[11.5px] leading-relaxed text-foreground";

const GearGlyph: Component = () => (
  <svg
    viewBox="0 0 24 24"
    class="size-4"
    fill="none"
    stroke="currentColor"
    stroke-width="1.75"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" />
    <circle cx="12" cy="12" r="3" />
  </svg>
);

const SendGlyph: Component = () => (
  <svg
    viewBox="0 0 24 24"
    class="size-4"
    fill="none"
    stroke="currentColor"
    stroke-width="2.5"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M12 19V5M5.5 11.5 12 5l6.5 6.5" />
  </svg>
);

/** Settings → doppel, over the space: closing Settings comes back here. */
function openDoppelSettings(): void {
  openSettingsSection("doppel");
}

// A name may hold dots and dashes, but does not end in one: "@my-app." at
// the end of a sentence names `my-app`.

/** What a card is, in a word, and where in the work it sits: "Loose end in
 *  build", "Risk in operate, investigated". */
export function doppelCardKindLine(item: DoppelItem): string {
  const kind = DOPPEL_KIND_LABEL[item.kind];
  const line = `${kind.charAt(0).toUpperCase()}${kind.slice(1)} in ${doppelStage(item)}`;
  return item.research ? `${line}, investigated` : line;
}

/** The start of `text` on one line, at most `max` characters. */
function firstChars(text: string, max: number): string {
  const line = text.replace(/\s+/g, " ").trim();
  return line.length > max ? `${line.slice(0, max).trimEnd()}…` : line;
}

/** Plain text with `@project` mentions in the project's colour. */
const Mentions: Component<{ text: string; projects?: readonly ProjectListItem[] }> = (p) => (
  <For each={p.text.split(/(@\w+(?:[.-]\w+)*)/)}>
    {(part) => {
      const project = () =>
        part.startsWith("@") ? doppelMentionedProject(part.slice(1), p.projects ?? []) : undefined;
      return (
        <Show when={project()} fallback={<>{part}</>}>
          {(found) => (
            <span class="font-medium" data-testid="doppel-mention">
              <span class="font-mono" style={{ color: found().color }}>
                {found().sigil}
              </span>{" "}
              {found().name}
            </span>
          )}
        </Show>
      );
    }}
  </For>
);

/** Plain text with `code` runs and `@project` mentions. */
const Inline: Component<{ text: string; projects?: readonly ProjectListItem[] }> = (p) => (
  <For each={doppelInline(p.text)}>
    {(run) => (
      <Show when={run.code} fallback={<Mentions text={run.text} projects={p.projects} />}>
        <code class="rounded bg-surface-sunken px-1 py-px font-mono text-[11.5px]">{run.text}</code>
      </Show>
    )}
  </For>
);

/** What a row of the conversation shows: a timeline entry, or one of the
 *  things only this opening of the chat has (the briefing, the one-time
 *  note on what doppel costs). */
type Row = { tail: boolean; head: boolean; tag: boolean; day: string | null } & (
  | DoppelEntry
  | { kind: "briefing"; key: string; atMs: number; slug: string; briefing: DoppelBriefing }
  | { kind: "intro"; key: string; atMs: number; slug: string }
);

type RowSeed = Row extends infer R
  ? R extends Row
    ? Omit<R, "tail" | "head" | "tag" | "day">
    : never
  : never;

const sideOf = (row: RowSeed): "user" | "doppel" | "event" =>
  row.kind === "briefing" || row.kind === "intro" ? "doppel" : doppelEntrySide(row);

/** A bubble, with the small face next to the last one of doppel's run. */
const Bubble: Component<{
  side: "user" | "doppel";
  tail: boolean;
  wide?: boolean;
  children: JSX.Element;
  /** What can be done about the message: the items of the quiet menu
   *  beside it. The conversation itself stays bubbles only. */
  menu?: () => JSX.Element;
  menuLabel?: string;
  /** The answers to a question doppel asks, as buttons under it. Only a
   *  question has them. */
  choices?: JSX.Element;
  /** A quiet line under it: the answer a question got. */
  note?: JSX.Element;
}> = (p) => (
  <div classList={{ "pr-[10%]": p.side === "doppel", "pl-[18%]": p.side === "user" }}>
    <div class="flex items-end gap-1.5" classList={{ "flex-row-reverse": p.side === "user" }}>
      <Show when={p.side === "doppel"}>
        <span class="mb-0.5 flex size-6 shrink-0 items-center justify-center text-foreground">
          <Show when={p.tail}>
            <DoppelFigure class="size-6" mood="idle" still />
          </Show>
        </span>
      </Show>
      <div
        class="doppel-bubble min-w-0"
        classList={{ "flex-1 max-w-[600px]": p.wide }}
        data-side={p.side}
        data-tail={p.tail ? "" : undefined}
        data-wide={p.wide ? "" : undefined}
      >
        {p.children}
      </div>
      <Show when={p.menu}>
        <DropdownMenu placement="bottom-start">
          <DropdownMenuTrigger
            as="button"
            type="button"
            class="mb-0.5 flex size-6 shrink-0 items-center justify-center self-end rounded-md text-foreground-dim transition-colors hover:bg-hover hover:text-foreground focus-ring"
            aria-label={p.menuLabel ?? "Message actions"}
            data-testid="doppel-message-menu"
          >
            <MoreGlyph class="size-3.5" />
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent class="ui-sans min-w-56">{p.menu?.()}</DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenu>
      </Show>
    </div>
    <Show when={p.choices}>
      <div class="mt-1.5 flex flex-wrap gap-1.5 pl-[30px]" data-testid="doppel-choices">
        {p.choices}
      </div>
    </Show>
    <Show when={p.note}>
      <p class="mt-1 pl-[30px] text-[11px] text-muted-foreground" data-testid="doppel-outcome">
        {p.note}
      </p>
    </Show>
  </div>
);

/** The answers to a question of doppel's, as buttons: the first is the
 *  one it suggests. */
const Choices: Component<{
  what: string;
  choices: readonly { label: string; run: () => void }[];
  disabled?: boolean;
}> = (p) => (
  <For each={p.choices}>
    {(c, i) => (
      <button
        type="button"
        class="doppel-chip focus-ring"
        data-primary={i() === 0 ? "" : undefined}
        aria-label={`${c.label}: ${p.what}`}
        disabled={p.disabled}
        onClick={() => c.run()}
      >
        {c.label}
      </button>
    )}
  </For>
);

/** The two answers to a question of doppel's. `no` names the second one
 *  ("Not this one" unless said). */
const AllowChoices: Component<{
  what: string;
  no?: string;
  onAnswer: (allow: boolean) => void;
}> = (p) => (
  <Choices
    what={p.what}
    choices={[
      { label: "Allow", run: () => p.onAnswer(true) },
      { label: p.no ?? "Not this one", run: () => p.onAnswer(false) },
    ]}
  />
);

/** A card's ways to close it. A reply in the chat closes no card (what it
 *  says is recorded for learning), so "it's wrong" is one of them. */
const CARD_CLOSE_ACTIONS = [
  { label: "Mark done", what: "mark it done", reason: "already_done" },
  { label: "Remind me tomorrow", what: "snooze it", reason: null },
  { label: "Dismiss", what: "dismiss it", reason: "not_wanted" },
  { label: "Dismiss — it's wrong", what: "dismiss it", reason: "wrong" },
] as const satisfies readonly {
  label: string;
  what: string;
  reason: DoppelDismissReason | null;
}[];

/** A job's state, beside its title: a small mark in the state's colour and
 *  its word. Only colour says the state; the mark is a rounded square. */
const JobStateMark: Component<{ state: DoppelJobState; label: string }> = (p) => (
  <Show when={p.label}>
    <span
      class="inline-flex shrink-0 items-center gap-1.5 text-[12px] font-medium"
      classList={{
        "text-warning": p.state === "needs",
        "text-success": p.state === "done",
        "text-muted-foreground": p.state !== "needs" && p.state !== "done",
      }}
      data-testid="doppel-job-state"
      data-state={p.state}
    >
      <span
        class="size-[7px] shrink-0 rounded-[2px] bg-current"
        classList={{ "doppel-pulse": p.state === "working" }}
        aria-hidden="true"
      />
      {p.label}
    </span>
  </Show>
);

/** The pull request a piece of work opened or merged: its receipt. A click
 *  opens it on GitHub. */
const JobPr: Component<{ pr: DoppelPr }> = (p) => (
  <button
    type="button"
    class="doppel-job-pr focus-ring"
    title={`Open ${p.pr.url}`}
    data-testid="doppel-pr"
    data-state={p.pr.state}
    onClick={() => void openUrl(p.pr.url).catch(() => undefined)}
  >
    <span class="font-semibold text-foreground">#{p.pr.number}</span>
    <span class="min-w-0 truncate text-foreground-subtle">{p.pr.title ?? "Pull request"}</span>
    <Show when={p.pr.additions != null && p.pr.deletions != null}>
      <span class="ml-auto shrink-0 font-mono text-[11.5px]" data-testid="doppel-pr-size">
        <span class="text-success">+{p.pr.additions}</span>{" "}
        <span class="text-destructive">−{p.pr.deletions}</span>
      </span>
    </Show>
    <span
      class="col-start-2 col-end-[-1] text-[12px]"
      classList={{
        "text-success": p.pr.state !== "closed" && p.pr.checks === "green",
        "text-destructive": p.pr.state === "open" && p.pr.checks === "red",
        "text-muted-foreground":
          p.pr.state === "closed" || (p.pr.checks !== "green" && p.pr.checks !== "red"),
      }}
    >
      {doppelPrStatus(p.pr)}
    </span>
  </button>
);

/** Undo on a line that told merges doppel made by itself: it opens the
 *  revert of each, which doppel merges once its checks pass. Only while
 *  something on the line can still be reverted; the lines after it say how
 *  the revert goes. */
const MergeUndo: Component<{ slug: string; line: DoppelMergeLine }> = (p) => {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const undo = () => {
    setBusy(true);
    setError(null);
    void undoDoppelMerges(p.slug, p.line.seq).then((failed) => {
      setBusy(false);
      setError(failed);
    });
  };
  return (
    <Show when={p.line.state === "undo"}>
      <Show when={error()}>
        {(e) => (
          <span class="text-[12px] text-destructive" data-testid="doppel-merge-undo-error">
            {e()}
          </span>
        )}
      </Show>
      <button
        type="button"
        class="doppel-job-toggle focus-ring"
        title="Open the revert and merge it once its checks pass"
        disabled={busy()}
        data-testid="doppel-merge-undo"
        onClick={undo}
      >
        {busy() ? "Undoing…" : "Undo"}
      </button>
    </Show>
  );
};

/** Line `seq` of a view's `merges`, when it told merges that can still be
 *  undone. */
const mergeLineOf = (
  merges: readonly DoppelMergeLine[] | undefined,
  seq: number,
): DoppelMergeLine | undefined => {
  const line = doppelMergeLine(merges, [seq]);
  return line?.state === "undo" ? line : undefined;
};

/**
 * One piece of doppel's work in the conversation: whose it is (the project's
 * mark in its colour), when it last changed, what it is with where it stands,
 * then what doppel says about it. What doppel did along the way is folded
 * under it as its steps. The quiet ⋯ menu holds what can be done about it;
 * only a question doppel asks has buttons.
 */
const JobFrame: Component<{
  job: DoppelJob;
  project: ProjectListItem;
  /** Say the project's name: more than one project's work is shown. */
  named: boolean;
  state: DoppelJobState;
  stateLabel: string;
  title?: string;
  atMs: number;
  now: number;
  /** The line shown as the job's text, left out of its steps. */
  shownSeq?: number;
  projects?: readonly ProjectListItem[];
  menu?: () => JSX.Element;
  menuLabel?: string;
  choices?: JSX.Element;
  /** Toggles beside the steps', such as More details. */
  toggles?: JSX.Element;
  /** The project's merge lines (`DoppelView.merges`): a job that told a
   *  merge doppel made by itself offers its Undo. */
  merges?: readonly DoppelMergeLine[];
  note?: JSX.Element;
  children?: JSX.Element;
}> = (p) => {
  const [stepsOpen, setStepsOpen] = createSignal(false);
  const steps = () => p.job.messages.filter((m) => m.seq !== p.shownSeq);
  const merge = () =>
    doppelMergeLine(
      p.merges,
      p.job.messages.map((m) => m.seq),
    );
  return (
    <article
      class="doppel-job"
      data-testid="doppel-job"
      data-job={p.job.id}
      data-state={p.state}
      aria-label={p.title ?? p.project.name}
    >
      <span
        class="doppel-job-sigil font-mono font-semibold"
        style={{ color: p.project.color }}
        aria-hidden="true"
        data-testid="doppel-job-sigil"
      >
        {p.project.sigil}
      </span>
      <div class="min-w-0">
        <div class="flex min-h-5 items-center gap-2 text-[12px] text-muted-foreground">
          <Show when={p.named}>
            <span class="min-w-0 truncate" data-testid="doppel-job-project">
              {p.project.name}
            </span>
          </Show>
          <span class="ml-auto shrink-0 tabular-nums" data-testid="doppel-job-at">
            {p.atMs <= p.now ? doppelClock(p.atMs) : ""}
          </span>
          <Show when={p.menu}>
            <DropdownMenu placement="bottom-end">
              <DropdownMenuTrigger
                as="button"
                type="button"
                class="-mr-1 flex size-5 shrink-0 items-center justify-center rounded-md text-foreground-dim transition-colors hover:bg-hover hover:text-foreground focus-ring"
                aria-label={p.menuLabel ?? "Actions"}
                data-testid="doppel-message-menu"
              >
                <MoreGlyph class="size-3.5" />
              </DropdownMenuTrigger>
              <DropdownMenuPortal>
                <DropdownMenuContent class="ui-sans min-w-56">{p.menu?.()}</DropdownMenuContent>
              </DropdownMenuPortal>
            </DropdownMenu>
          </Show>
        </div>
        <Show when={p.title}>
          {(title) => (
            <h3
              class="mt-0.5 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-[15px] font-semibold leading-snug tracking-[-0.005em] text-foreground"
              data-testid="doppel-job-title"
            >
              <span class="min-w-0">{title()}</span>
              <JobStateMark state={p.state} label={p.stateLabel} />
            </h3>
          )}
        </Show>
        <div class="doppel-job-body">{p.children}</div>
        <Show when={p.choices || p.toggles || steps().length > 0 || merge()?.state === "undo"}>
          <div class="mt-2.5 flex flex-wrap items-center gap-1.5">
            <Show when={p.choices}>
              <div class="flex flex-wrap gap-1.5" data-testid="doppel-choices">
                {p.choices}
              </div>
            </Show>
            <div class="ml-auto flex items-center gap-3">
              <Show when={merge()}>
                {(line) => <MergeUndo slug={p.project.slug} line={line()} />}
              </Show>
              {p.toggles}
              <Show when={steps().length > 0}>
                <button
                  type="button"
                  class="doppel-job-toggle focus-ring"
                  aria-expanded={stepsOpen()}
                  data-testid="doppel-job-steps-toggle"
                  onClick={() => setStepsOpen((v) => !v)}
                >
                  {steps().length === 1 ? "1 step" : `${steps().length} steps`}
                </button>
              </Show>
            </div>
          </div>
        </Show>
        <Show when={p.note}>
          <p class="mt-1 text-[11.5px] text-muted-foreground" data-testid="doppel-outcome">
            {p.note}
          </p>
        </Show>
        <Show when={stepsOpen()}>
          <ol class="doppel-job-steps" aria-label="What doppel did" data-testid="doppel-job-steps">
            <For each={steps()}>
              {(m) => (
                <li data-testid="doppel-job-step" data-role={m.role}>
                  <span class="min-w-0 break-words">
                    <Inline text={m.text} projects={p.projects} />
                  </span>
                  <span class="shrink-0 tabular-nums text-foreground-dim">
                    {doppelClock(m.atMs)}
                  </span>
                </li>
              )}
            </For>
          </ol>
        </Show>
      </div>
    </article>
  );
};

/** What a job's newest line offers: its live duty and that duty's ⋯ actions. */
function jobLine(job: DoppelJob, view: DoppelView) {
  for (const m of [...job.messages].reverse()) {
    const duty = doppelMessageDuty(m, view.duties);
    if (duty) return { message: m, duty };
  }
  const message = job.messages.at(-1);
  return message ? { message, duty: job.duty } : undefined;
}

/** The newest thing doppel wrote about a job, as its text. */
function jobSaid(job: DoppelJob): DoppelMessage | undefined {
  return [...job.messages].reverse().find((m) => m.role === "doppel");
}

/** A card doppel raised, as a job: what it found, where it stands and the
 *  pull request it went into, with what can be done about it in its menu. */
const CardJob: Component<{
  job: DoppelJob;
  item: DoppelItem;
  view: DoppelView;
  project: ProjectListItem;
  named: boolean;
  atMs: number;
  now: number;
  projects?: readonly ProjectListItem[];
  onHint: (hint: string | null) => void;
  /** Answer the card in the chat. */
  onReply?: () => void;
  /** The newest line's own ⋯ actions (a duty about the card). */
  lineActions: () => DoppelMessageAction[];
  onLineAction: (m: DoppelMessage, a: DoppelMessageAction) => void;
  /** The newest line's question, with its answers, when its duty asks. */
  lineChoices?: () => JSX.Element | undefined;
  lineDetail?: () => JSX.Element | undefined;
  /** More of its ⋯ menu: a learned responsibility that acted on it. */
  more?: () => JSX.Element;
}> = (p) => {
  const [open, setOpen] = createSignal(false);
  const [why, setWhy] = createSignal(false);
  const [pending, setPending] = createSignal<"start" | "fix" | null>(null);
  const slug = () => p.project.slug;
  const investigating = () => p.view.researching.includes(p.item.id);
  const actions = createMemo(() => doppelActions(p.item, p.view));
  const live = () => p.item.status === "open" && !p.job.closed;
  const state = () => doppelJobState(p.job, p.view);
  const said = () => jobSaid(p.job);
  const line = () => jobLine(p.job, p.view);
  const offers = () => live() && (actions().primary !== null || actions().others.length > 0);
  const working = () => {
    if (p.item.status === "claimed") {
      const who = p.item.claimedHarness ? kindDisplayLabel(p.item.claimedHarness) : "a session";
      return `${who} is working on it`;
    }
    if (p.item.status === "landed") return "session finished — checking the result";
    return investigating() ? "being investigated" : null;
  };
  // Start and fix hold each other back while one of them is under way; an
  // investigation has its own state in the view.
  const held = (action: DoppelAction) =>
    action === "investigate" ? investigating() : pending() !== null;
  const run = async (action: DoppelAction) => {
    if (held(action)) return;
    // Read everything now: the card is often claimed before the action returns.
    const args = { slug: slug(), rootPath: p.project.rootPath, view: p.view, item: p.item };
    if (action !== "investigate") setPending(action);
    if (action === "fix") p.onHint("Creating a worktree for the fix…");
    let error: string | null;
    try {
      error = await performDoppelAction(action, args);
    } catch (e) {
      error = doppelReason(e);
    }
    setPending(null);
    // A session opened in front of the user: get out of its way.
    if (!error && action === "start") closeDoppelInbox();
    else p.onHint(error ?? doppelActionStarted(action));
  };
  const act = (action: DoppelAction, primary: boolean) => (
    <DropdownMenuItem
      class="text-[13px]"
      disabled={held(action)}
      title={doppelActionTitle(action, p.item, p.view)}
      data-primary={primary ? "true" : undefined}
      onSelect={() => void run(action)}
    >
      <span classList={{ "font-medium": primary }}>
        {action === "investigate" && investigating()
          ? "Investigating…"
          : DOPPEL_ACTION_LABEL[action]}
      </span>
      <span class="ml-auto pl-4 text-[11px] text-foreground-subtle">
        {doppelActionNote(action, p.item) ?? DOPPEL_ACTION_COST[action]}
      </span>
    </DropdownMenuItem>
  );

  // The exact prompt a fix is started with, from the backend, fetched when
  // the fold opens. Without a fix on offer, what a session started here is
  // told instead.
  const [promptOpen, setPromptOpen] = createSignal(false);
  const fixOffered = () => actions().primary === "fix" || actions().others.includes("fix");
  const [fixPrompt, setFixPrompt] = createSignal<{ text: string } | { error: string } | null>(null);
  const togglePrompt = () => {
    const next = !promptOpen();
    setPromptOpen(next);
    if (next && fixOffered()) {
      setFixPrompt(null);
      void loadDoppelFixPrompt(slug(), p.item.id).then(setFixPrompt);
    }
  };
  const change = (what: string, call: Promise<unknown>) => doppelTry(call, what, p.onHint);
  // A fix a look asked for, where fixes wait for the user: the card asks.
  const fixQuestion = () => (live() ? doppelFixQuestion(p.item, p.view) : null);

  return (
    <JobFrame
      job={p.job}
      project={p.project}
      named={p.named}
      state={state()}
      stateLabel={doppelJobStateLabel(p.job, state())}
      title={p.item.title}
      atMs={p.atMs}
      now={p.now}
      shownSeq={said()?.seq}
      projects={p.projects}
      merges={p.view.merges}
      menuLabel={`Actions for: ${p.item.title}`}
      choices={
        fixQuestion() ? (
          <Choices
            what={p.item.title}
            disabled={pending() !== null}
            choices={[
              { label: "Fix it", run: () => void run("fix") },
              {
                label: "Not now",
                run: () => change("leave it", declineDoppelFix(slug(), p.item.id)),
              },
            ]}
          />
        ) : (
          p.lineChoices?.()
        )
      }
      menu={() => (
        <div data-testid="doppel-actions">
          <Show when={p.onReply}>
            {(onReply) => (
              <>
                <DropdownMenuItem class="text-[13px]" onSelect={() => onReply()()}>
                  Reply
                </DropdownMenuItem>
                <DropdownMenuSeparator />
              </>
            )}
          </Show>
          {/* Work doppel picked on its own says why it picked it. */}
          <Show when={p.item.because}>
            <DropdownMenuItem class="text-[13px]" onSelect={() => setWhy((v) => !v)}>
              Why this?
            </DropdownMenuItem>
            <DropdownMenuSeparator />
          </Show>
          <Show when={offers()}>
            <Show when={actions().primary}>{(action) => act(action(), true)}</Show>
            <For each={actions().others}>{(action) => act(action, false)}</For>
            <DropdownMenuSeparator />
          </Show>
          {/* What the duty about it offers, from the newest line. */}
          <Show when={line() && p.lineActions().length > 0}>
            <For each={p.lineActions()}>
              {(a) => (
                <DropdownMenuItem
                  class="text-[13px]"
                  onSelect={() => p.onLineAction(line()!.message, a)}
                >
                  {a.label}
                </DropdownMenuItem>
              )}
            </For>
            <DropdownMenuSeparator />
          </Show>
          {/* Work doppel started runs in the background; this brings it forward. */}
          <Show when={!live() && p.item.claimedBy}>
            <DropdownMenuItem
              class="text-[13px]"
              onSelect={() => {
                if (showDoppelSession(slug(), p.item)) closeDoppelInbox();
                else p.onHint("That session is no longer running.");
              }}
            >
              Show the session
            </DropdownMenuItem>
          </Show>
          <Show when={!live() && !p.job.closed}>
            <DropdownMenuItem
              class="text-[13px]"
              onSelect={() => change("put it back", restoreDoppelItem(slug(), p.item.id))}
            >
              Put back as open
            </DropdownMenuItem>
            <DropdownMenuSeparator />
          </Show>
          <Show when={!p.job.closed}>
            <For each={CARD_CLOSE_ACTIONS}>
              {(a) => (
                <DropdownMenuItem
                  class="text-[13px]"
                  onSelect={() =>
                    change(
                      a.what,
                      a.reason === null
                        ? snoozeDoppelItem(slug(), p.item.id, 24)
                        : dismissDoppelItem(slug(), p.item.id, a.reason),
                    )
                  }
                >
                  {a.label}
                </DropdownMenuItem>
              )}
            </For>
          </Show>
          <Show when={p.more}>
            {(more) => (
              <>
                <DropdownMenuSeparator />
                {more()()}
              </>
            )}
          </Show>
        </div>
      )}
      toggles={
        <>
          <Show when={p.job.closed}>
            <button
              type="button"
              class="doppel-job-toggle focus-ring"
              aria-label={`Restore: ${p.item.title}`}
              onClick={() => change("restore it", restoreDoppelItem(slug(), p.item.id))}
            >
              Restore
            </button>
          </Show>
          <button
            type="button"
            class="doppel-job-toggle focus-ring"
            aria-expanded={open()}
            aria-label={`${open() ? "Hide" : "Show"} details of: ${p.item.title}`}
            onClick={() => setOpen((v) => !v)}
          >
            {open() ? "Fewer details" : "Details"}
          </button>
        </>
      }
    >
      {/* What doppel last said about it, else why it matters, the way a
          friend would say it. A risk still open is marked. */}
      {/* Put away by the user (dismissed, snoozed): a quiet line says how. */}
      <Show
        when={!(p.job.closed && p.item.status !== "done")}
        fallback={
          <p class="mt-1 text-[12.5px] text-muted-foreground" data-testid="doppel-closed-item">
            {doppelClosedLabel(p.item)}
          </p>
        }
      >
        <p
          class="mt-1 whitespace-pre-wrap break-words leading-relaxed text-foreground-subtle"
          classList={{ "line-clamp-3": !open() && !said() }}
          data-testid="doppel-job-text"
        >
          <Show when={p.item.kind === "risk" && live()}>
            <TriangleAlertIcon class="mr-1 inline size-3.5 align-[-2px] text-warning" />
          </Show>
          <Show when={said()} fallback={p.item.why}>
            {(m) => <Inline text={m().text} projects={p.projects} />}
          </Show>
        </p>
      </Show>
      {/* Cards that joined this one: its fix settles them too. */}
      <Show when={p.item.joined?.length}>
        <p class="mt-1 text-[12.5px] text-muted-foreground" data-testid="doppel-joined">
          Also: {p.item.joined!.map((card) => card.title).join(", ")}
        </p>
      </Show>

      <Show when={working()}>
        {(line) => (
          <p
            class="mt-1.5 flex items-center gap-2 text-[12.5px] text-muted-foreground"
            data-testid="doppel-working"
          >
            <Show
              when={p.item.status !== "landed"}
              fallback={<CheckIcon class="size-3.5 shrink-0 text-muted-foreground" />}
            >
              <LoaderIcon
                class="size-3.5 shrink-0 motion-safe:animate-spin"
                classList={{ "text-success": p.item.status === "claimed" }}
              />
            </Show>
            <span class="min-w-0">
              {line()}
              <Show when={p.item.fixBranch}>
                {(branch) => (
                  <span
                    class="font-mono text-[11.5px] text-muted-foreground"
                    data-testid="doppel-fix-branch"
                  >
                    {" "}
                    · on {branch()}
                    {p.item.dispatchAuto ? " · started on its own" : ""}
                  </span>
                )}
              </Show>
            </span>
          </p>
        )}
      </Show>

      {/* Where the work went: the fix's pull request, with its checks. */}
      <Show when={p.item.pr}>{(pr) => <JobPr pr={pr()} />}</Show>

      {/* A fix that could not start is said in the conversation; the card
          keeps a short reminder until the next attempt. */}
      <Show when={live() && p.item.fixFailedAtMs}>
        {(at) => (
          <p class="mt-2 text-[12.5px] text-muted-foreground" data-testid="doppel-fix-failed">
            The last fix could not start (
            {doppelAge(at(), p.now) === "now" ? "just now" : `${doppelAge(at(), p.now)} ago`}); see
            above for why.
          </p>
        )}
      </Show>

      <Show when={why() && p.item.because}>
        {(because) => (
          <p class="mt-2 text-[12.5px] text-muted-foreground" data-testid="doppel-why">
            Picked on its own: {because().replace(/[.\s]+$/, "")}.
          </p>
        )}
      </Show>

      <Show
        when={fixQuestion()}
        fallback={
          <Show when={live() && !p.item.fixNotNow && doppelRecommendation(p.item, p.view)}>
            {(line) => (
              <p class="mt-2 text-[12.5px] text-muted-foreground" data-testid="doppel-recommends">
                {line()}
              </p>
            )}
          </Show>
        }
      >
        {(question) => (
          <p class="mt-2.5 text-[13.5px] text-foreground" data-testid="doppel-fix-question">
            {question()}
          </p>
        )}
      </Show>
      <Show when={!fixQuestion()}>{p.lineDetail?.()}</Show>

      <Show when={open()}>
        <div
          class="mt-3 space-y-3 border-t border-border-subtle pt-3 text-[13px] text-foreground-subtle"
          data-testid="doppel-details"
        >
          <p class="text-[12px] text-muted-foreground" data-testid="doppel-card-kind">
            {doppelCardKindLine(p.item)}
          </p>
          <Show when={said()}>
            <p class="leading-relaxed">{p.item.why}</p>
          </Show>
          <Show when={p.item.note}>{(note) => <p class="leading-relaxed">{note()}</p>}</Show>
          {/* What it saw: quotes, places and links, each on its own line
              against a quiet rule, read as a list rather than as code. */}
          <Show when={p.item.evidence.length > 0}>
            <ul class="space-y-1.5" aria-label="What doppel saw">
              <For each={p.item.evidence}>
                {(e) => (
                  <li class="break-words border-l-2 border-border-strong pl-2.5 text-[12.5px] leading-relaxed">
                    <Show when={doppelEvidenceUrl(e)} fallback={e}>
                      {(url) => (
                        <button
                          type="button"
                          class={`text-left ${LINK}`}
                          title={`Open ${url()}`}
                          onClick={() => void openUrl(url()).catch(() => undefined)}
                        >
                          {e}
                        </button>
                      )}
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Show>
          <Show when={p.item.research}>
            {(report) => (
              <p
                class="whitespace-pre-wrap rounded-xl bg-canvas/60 px-3 py-2.5 leading-relaxed text-foreground"
                data-testid="doppel-research"
              >
                {report()}
              </p>
            )}
          </Show>
          {/* The exact text an agent is started with, so the user approves
              the instruction and not just a title. */}
          <Show when={offers()}>
            <div
              class="overflow-hidden rounded-xl border border-border-subtle bg-canvas/60"
              data-testid="doppel-prompt"
            >
              <button
                type="button"
                class="flex w-full items-center gap-2 px-3 py-2 text-left text-[12.5px] hover:bg-hover focus-ring"
                aria-expanded={promptOpen()}
                onClick={togglePrompt}
              >
                <Dynamic
                  component={promptOpen() ? ChevronDownIcon : ChevronRightIcon}
                  class="size-3.5 shrink-0 text-muted-foreground"
                />
                <span class="font-medium text-foreground">What the agent will be told</span>
              </button>
              <Show when={promptOpen()}>
                <div class="border-t border-border-subtle px-3 pb-3 pt-2">
                  <p class="text-[12px] text-muted-foreground">
                    {fixOffered()
                      ? "When you choose Fix in a worktree:"
                      : "When you start a session here:"}
                  </p>
                  <Show
                    when={fixOffered()}
                    fallback={
                      <pre class={`mt-1.5 ${CODE_BLOCK}`}>{doppelLaunchPrompt(p.item)}</pre>
                    }
                  >
                    <Show
                      when={fixPrompt()}
                      keyed
                      fallback={<p class="mt-1.5 text-[12px]">Loading…</p>}
                    >
                      {(got) =>
                        "text" in got ? (
                          <pre class={`mt-1.5 ${CODE_BLOCK}`}>{got.text}</pre>
                        ) : (
                          <p class="mt-1.5 text-[12px]" data-testid="doppel-prompt-error">
                            Could not load it: {got.error}
                          </p>
                        )
                      }
                    </Show>
                  </Show>
                </div>
              </Show>
            </div>
          </Show>
        </div>
      </Show>
    </JobFrame>
  );
};

/** Something doppel follows without a card, as a job: the duty's title and
 *  where it stands, what doppel last said about it, and the duty's question
 *  when it asks one. */
const DutyJob: Component<{
  job: DoppelJob;
  view: DoppelView;
  project: ProjectListItem;
  named: boolean;
  atMs: number;
  now: number;
  projects?: readonly ProjectListItem[];
  lineActions: () => DoppelMessageAction[];
  onLineAction: (m: DoppelMessage, a: DoppelMessageAction) => void;
  lineChoices?: () => JSX.Element | undefined;
  /** What the newest line's question looks like below its text. */
  lineDetail?: () => JSX.Element | undefined;
  /** More of its ⋯ menu: a learned responsibility that acted on it. */
  more?: () => JSX.Element;
}> = (p) => {
  const state = () => doppelJobState(p.job, p.view);
  const shown = () => p.job.messages.at(-1);
  const title = () => doppelJobTitle(p.job);
  return (
    <JobFrame
      job={p.job}
      project={p.project}
      named={p.named}
      state={state()}
      stateLabel={doppelJobStateLabel(p.job, state())}
      title={title()}
      atMs={p.atMs}
      now={p.now}
      shownSeq={shown()?.seq}
      projects={p.projects}
      merges={p.view.merges}
      menuLabel={`Actions for: ${title() ?? "this"}`}
      choices={p.lineChoices?.()}
      menu={
        p.lineActions().length > 0 || p.more
          ? () => (
              <>
                <For each={p.lineActions()}>
                  {(a) => (
                    <DropdownMenuItem
                      class="text-[13px]"
                      onSelect={() => p.onLineAction(shown()!, a)}
                    >
                      {a.label}
                    </DropdownMenuItem>
                  )}
                </For>
                <Show when={p.more}>
                  {(more) => (
                    <>
                      <Show when={p.lineActions().length > 0}>
                        <DropdownMenuSeparator />
                      </Show>
                      {more()()}
                    </>
                  )}
                </Show>
              </>
            )
          : undefined
      }
    >
      <Show when={shown()}>
        {(m) => (
          <p
            class="mt-1 whitespace-pre-wrap break-words leading-relaxed"
            classList={{
              "text-foreground-subtle": !!title(),
              "text-foreground": !title(),
            }}
            data-testid="doppel-job-text"
          >
            <Inline text={m().text} projects={p.projects} />
          </p>
        )}
      </Show>
      {p.lineDetail?.()}
    </JobFrame>
  );
};

/** doppel's one question which read-only checks it may run (plan 25
 *  §3.11): every check, built by code from the project's files, with Allow
 *  and Not these under it. One can be left out from the ⋯ menu first; a
 *  left-out one is struck through. */
const ChecksBubble: Component<{
  question: DoppelCheckQuestion;
  view: DoppelView;
  tail: boolean;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const slug = () => p.view.projectSlug;
  const every = () => (p.view.projectConfig?.settings ?? p.view.settings).heartbeatMinutes;
  const open = () => p.question.items.filter((i) => !i.leftOut);
  const answer = (allow: boolean) =>
    doppelTry(
      answerDoppelChecks(slug(), p.question.id, allow),
      allow ? "allow them" : "record that",
      p.onHint,
    );
  return (
    <Bubble
      side="doppel"
      tail={p.tail}
      wide
      menuLabel="Leave out a check"
      menu={
        open().length > 0
          ? () => (
              <For each={open()}>
                {(item) => (
                  <DropdownMenuItem
                    class="text-[13px]"
                    onSelect={() =>
                      doppelTry(
                        leaveOutDoppelCheck(slug(), p.question.id, item.key),
                        "leave it out",
                        p.onHint,
                      )
                    }
                  >
                    Leave out: {item.label.replaceAll("`", "")}
                  </DropdownMenuItem>
                )}
              </For>
            )
          : undefined
      }
      choices={<AllowChoices what="the read-only checks" no="Not these" onAnswer={answer} />}
    >
      <p>{doppelChecksHeading(p.question, every())}</p>
      <ul class="mt-1.5 space-y-1 text-[13px]">
        <For each={p.question.items}>
          {(item) => {
            const parts = doppelCheckParts(item);
            return (
              <li
                class="break-words"
                classList={{ "line-through opacity-60": item.leftOut }}
                data-testid="doppel-check-item"
                data-left-out={item.leftOut ? "" : undefined}
              >
                <Inline text={parts.label} />
                <Show when={parts.note}>{(note) => <> ({note()})</>}</Show>
                <For each={parts.commands}>
                  {(command, i) => (
                    <>
                      {i() === 0 ? ": " : ", then "}
                      <code class="break-all rounded bg-surface-sunken px-1 py-px font-mono text-[11.5px]">
                        {command}
                      </code>
                    </>
                  )}
                </For>
              </li>
            );
          }}
        </For>
      </ul>
    </Bubble>
  );
};

/** doppel's question about where a project stands (whether people rely on a
 *  release, whether a focus is still right). The answer is the user's own
 *  click, Yes or No under it; what it changed is said in the chat. */
const SituationQuestionBubble: Component<{
  question: DoppelSituationQuestion;
  view: DoppelView;
  tail: boolean;
  projects: readonly ProjectListItem[];
  onHint: (hint: string | null) => void;
}> = (p) => {
  const answer = (yes: boolean) =>
    doppelTry(
      doppelSituationAnswer(p.view.projectSlug, p.question.id, yes),
      "record your answer",
      p.onHint,
    );
  return (
    <Bubble
      side="doppel"
      tail={p.tail}
      wide
      choices={
        <>
          <button
            type="button"
            class="doppel-chip focus-ring"
            aria-label={`Yes: ${p.question.text}`}
            onClick={() => answer(true)}
          >
            Yes
          </button>
          <button
            type="button"
            class="doppel-chip focus-ring"
            aria-label={`No: ${p.question.text}`}
            onClick={() => answer(false)}
          >
            No
          </button>
        </>
      }
    >
      <p class="whitespace-pre-wrap break-words">
        <Inline text={p.question.text} projects={p.projects} />
      </p>
    </Bubble>
  );
};

/**
 * doppel asks whether it may follow a project's DOPPEL.md or `.raum.toml`
 * instructions as they are now (plan 70 A6). Until Allow, nothing they say
 * starts work on its own. The ⋯ menu shows the file.
 */
const TextApprovalBubble: Component<{
  approval: DoppelTextApproval;
  view: DoppelView;
  tail: boolean;
  projects: readonly ProjectListItem[];
  onHint: (hint: string | null) => void;
}> = (p) => {
  const [shown, setShown] = createSignal(false);
  const [pending, setPending] = createSignal(false);
  const answer = (allow: boolean) => {
    setPending(true);
    void answerDoppelTextApproval(p.view.projectSlug, p.approval.path, p.approval.blob, allow)
      .then((said) => p.onHint(said))
      .catch((e: unknown) => p.onHint(doppelReason(e)))
      .finally(() => setPending(false));
  };
  return (
    <Bubble
      side="doppel"
      tail={p.tail}
      wide
      menuLabel={`Actions for: ${p.approval.text}`}
      menu={() => (
        <DropdownMenuItem class="text-[13px]" onSelect={() => setShown((v) => !v)}>
          {shown() ? "Hide the file" : "Show the file"}
        </DropdownMenuItem>
      )}
      choices={
        <Choices
          what={p.approval.text}
          disabled={pending()}
          choices={[
            { label: "Allow", run: () => answer(true) },
            { label: "Not this one", run: () => answer(false) },
          ]}
        />
      }
    >
      <p class="whitespace-pre-wrap break-words">
        <Inline text={p.approval.text} projects={p.projects} />
      </p>
      <Show when={shown()}>
        <pre
          class="mt-1.5 max-h-64 overflow-auto whitespace-pre-wrap break-words text-[12px] text-muted-foreground"
          data-testid="doppel-text-preview"
        >
          {p.approval.preview}
        </pre>
      </Show>
    </Bubble>
  );
};

/** What the user did often enough for doppel to ask about. */
const OFFER_DID: Record<DoppelCapability, string> = {
  research: "started the investigations I suggested",
  fix: "started the fixes I suggested",
  observe: "allowed the health checks I asked about",
};
const OFFER_MEANS: Record<DoppelCapability, string> = {
  research:
    "An investigation is read-only and runs on the stronger model, so it uses more of your budget.",
  fix: "A fix runs as a visible session in a new worktree; it never touches your checkout and never merges, and each one still asks you before raum pushes it.",
  observe:
    "A health check is a read-only command against your infrastructure, run on this computer with your own login.",
};

/**
 * doppel learned something about what it may do: the user kept doing it
 * themselves, so it asks, once, whether to do it on its own in this project
 * from now on. Counted from the user's own clicks only.
 */
const OfferBubble: Component<{
  offer: DoppelPermissionOffer;
  view: DoppelView;
  tail: boolean;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const what = () =>
    DOPPEL_CAPABILITY_LABEL[p.offer.capability].replace(" it proposes", " I propose");
  const answer = (allow: boolean) =>
    void setDoppelPermission(
      p.view.projectSlug,
      p.offer.capability,
      allow ? "auto" : "keep_asking",
    ).then(p.onHint);
  return (
    <Bubble
      side="doppel"
      tail={p.tail}
      wide
      choices={
        <>
          <button
            type="button"
            class="doppel-chip focus-ring"
            data-primary=""
            aria-label={`Yes: ${what()} on your own`}
            onClick={() => answer(true)}
          >
            Yes, on your own
          </button>
          <button
            type="button"
            class="doppel-chip focus-ring"
            aria-label={`Keep asking before you ${what()}`}
            onClick={() => answer(false)}
          >
            Keep asking
          </button>
        </>
      }
    >
      <p>
        You {OFFER_DID[p.offer.capability]} {p.offer.times} times here. Should I {what()} on my own
        in this project from now on?
      </p>
      <p class="mt-1.5 text-[12px] text-muted-foreground">
        {OFFER_MEANS[p.offer.capability]} It stays inside your budget, and you can tell me any time
        to ask again.
      </p>
    </Bubble>
  );
};

/** How often a watch from the repository would run and when it speaks up. */
function cadence(source: DoppelSource): string {
  if (source.kind === "routine") return source.schedule ?? "";
  const every = source.everyMinutes ? `every ${source.everyMinutes} min` : null;
  const report =
    source.report === "failure"
      ? "speaks up when it fails"
      : source.report === "change"
        ? "speaks up when its output changes"
        : null;
  return [every, report].filter(Boolean).join(" · ");
}

/**
 * A watch or routine the repository declared, waiting for the user's OK. It
 * never runs before, so it is asked in the conversation, saying exactly what
 * would run and that anyone who can push to the repository wrote it.
 */
const ConsentBubble: Component<{
  source: DoppelSource;
  view: DoppelView;
  tail: boolean;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const s = () => p.source;
  const answer = (allow: boolean) =>
    void setDoppelSourceConsent(p.view.projectSlug, s(), allow).then(p.onHint);
  return (
    <Bubble
      side="doppel"
      tail={p.tail}
      wide
      choices={<AllowChoices what={s().label} onAnswer={answer} />}
    >
      <p>
        {s().kind === "routine"
          ? "The repository asks me to follow this routine:"
          : "The repository asks me to run this check:"}
      </p>
      <Show
        when={s().kind === "routine"}
        fallback={
          <pre class={`mt-1.5 rounded-lg bg-surface-sunken px-2.5 py-2 ${CODE_BLOCK}`}>
            {s().command}
          </pre>
        }
      >
        <p class="mt-1.5 whitespace-pre-wrap rounded-lg bg-surface-sunken px-2 py-1.5 text-[12px]">
          “{s().instruction}”
        </p>
      </Show>
      <p class="mt-1.5 text-[12px] text-muted-foreground">
        {s().label}
        {cadence(s()) ? ` · ${cadence(s())}` : ""}. It is in the repository's .raum.toml, which
        anyone who can push to it can change, so it never runs until you allow it.
        {s().kind === "routine" ? "" : " Read-only, on this computer with your own login."}
      </p>
    </Bubble>
  );
};

/** A line the conversation says about itself, centred between the bubbles.
 *  `inline` when it shares its row with a menu, which then sits beside it. */
const Notice: Component<{
  children: JSX.Element;
  testId?: string;
  role?: "status";
  inline?: boolean;
}> = (p) => (
  <p
    class="max-w-[85%] text-center text-[11.5px] leading-snug text-muted-foreground"
    classList={{ "mx-auto": !p.inline }}
    role={p.role}
    data-testid={p.testId}
  >
    {p.children}
  </p>
);

/** The chat. `view` is the active project's; `others` are the remaining
 *  projects doppel watches. Exported for tests; mounted in doppel's space. */
export const DoppelChat: Component<{
  view: DoppelView;
  project: ProjectListItem;
  others?: { view: DoppelView; project: ProjectListItem }[];
  /** Put the cursor in the message box as the chat opens. */
  focusComposer?: boolean;
}> = (props) => {
  const [hint, setHint] = createSignal<string | null>(null);
  /** ⋯ Show examples: shown in a popover by its message, never in the thread. */
  const [samples, setSamples] = createSignal<DoppelSamplesShown | null>(null);
  // oxlint-disable-next-line solid/reactivity
  const [draft, setDraftSignal] = createSignal(doppelDraft(props.view.projectSlug));
  const [sending, setSending] = createSignal(false);
  /** What was just sent, shown at once: the thread only has it a moment later. */
  const [outgoing, setOutgoing] = createSignal<{
    text: string;
    to: string;
    afterSeq: number;
  } | null>(null);
  const [briefingOpen, setBriefingOpen] = createSignal(false);
  const [now, setNow] = createSignal(Date.now());
  const [atEnd, setAtEnd] = createSignal(true);
  const [pinIndex, setPinIndex] = createSignal(0);
  /** Older messages loaded by scrolling up, per project, and the projects
   *  with nothing older left. */
  const [older, setOlder] = createSignal<Record<string, DoppelThreadPage[]>>({});
  const [startOf, setStartOf] = createSignal<Record<string, true>>({});
  /** Answers to questions on their way. */
  const [confirming, setConfirming] = createSignal<ReadonlySet<number>>(new Set());
  const openedAt = Date.now();
  // The note on what doppel costs is said once: read when this chat closes.
  // oxlint-disable-next-line solid/reactivity
  const introShown = !doppelIntroRead();
  onCleanup(() => {
    if (introShown) markDoppelIntroRead();
  });
  let scroller: HTMLDivElement | undefined;
  let composer: HTMLTextAreaElement | undefined;
  /** Rows that came in after the chat opened slide in; the rest are just there. */
  let settled = false;

  const v = () => props.view;
  const slug = () => v().projectSlug;
  const setDraft = (text: string) => {
    setDraftSignal(text);
    setDoppelDraft(slug(), text);
  };
  const sources = createMemo(() => {
    const here = { view: v(), project: props.project };
    return [here, ...(props.others ?? []).filter((o) => o.view.enabled)];
  });
  /** More than one project talks here: the chat can show one alone. */
  const multi = () => sources().length > 1;
  const sourceOf = (s: string) => sources().find((src) => src.view.projectSlug === s);
  const viewOf = (s: string) =>
    s === slug() ? v() : props.others?.find((o) => o.view.projectSlug === s)?.view;
  // Recurring work doppel asked to take over, in every project it speaks for.
  createEffect(() => sources().forEach((src) => watchDoppelWorkflow(src.view.projectSlug)));
  /** Message `seq` of `s` asks to take over recurring work, unanswered yet. */
  const workflowAsks = (s: string, seq: number) => {
    const r = doppelResponsibilityAsked(doppelWorkflow(s), seq);
    return r && doppelResponsibilityAsks(r) ? r : undefined;
  };
  const workflowPin = (s: string, seq: number) => {
    const r = workflowAsks(s, seq);
    return r ? doppelResponsibilityPin(r) : "";
  };
  // ── One project alone ────────────────────────────────────────────────
  // The chat speaks for every project, or shows one of them alone: its
  // messages, cards and questions, what waits there, and what is written
  // goes there unless it names another (`lib/doppelSpace.ts`).
  /** The project shown alone, while doppel speaks for it among others. */
  const narrowed = createMemo(() => {
    const only = doppelChatProject();
    return only !== null && multi() && sourceOf(only) ? only : null;
  });
  /** The projects whose conversation is shown. */
  const shown = createMemo(() => {
    const only = narrowed();
    return only ? sources().filter((src) => src.view.projectSlug === only) : sources();
  });
  /** The project the conversation is about: the one shown alone, else the
   *  active one. */
  const here = () => narrowed() ?? slug();
  const hereView = () => viewOf(here()) ?? v();
  /** More than one project's messages are shown, so each says whose it is. */
  const mixed = () => shown().length > 1;
  const tag = (s: string) => (mixed() ? sourceOf(s)?.project.name : undefined);
  /** What doppel is doing right now, the active project's work first. */
  const busyAt = createMemo(() => {
    for (const src of sources()) {
      const activity = doppelActivity(src.view);
      if (activity) return { activity, project: src.project };
    }
    return null;
  });
  const busy = () => busyAt()?.activity ?? null;
  /** What doppel is doing for the projects shown: the conversation's typing line. */
  const busyHere = createMemo(() => {
    for (const src of shown()) {
      const activity = doppelActivity(src.view);
      if (activity) return activity;
    }
    return null;
  });
  const meter = createMemo(() => doppelMeter(sources().map((s) => s.view)));
  const gettingToKnow = createMemo(() => doppelGettingToKnow(hereView()));
  const receipt = createMemo(() => {
    const names = new Map(sources().map((s) => [s.view.projectSlug, s.project.name]));
    return doppelReceipt(
      shown().map((s) => s.view),
      now(),
      (slug) => names.get(slug) ?? slug,
    );
  });

  /** Every project's conversation: what is shown, and what waits in each. */
  const timeline = createMemo(() =>
    doppelTimeline(
      sources().map((s) => s.view),
      older(),
    ),
  );
  const rows = createMemo<Row[]>(() => {
    const only = narrowed();
    const seeds: RowSeed[] = only ? timeline().filter((e) => e.slug === only) : [...timeline()];
    // The briefing belongs to when the user came back; the note on cost is
    // the newest thing until it was read. The briefing speaks for every
    // project, so it waits while one is shown alone.
    const extras: RowSeed[] = [];
    const b = doppelBriefing();
    if (b && !only) {
      extras.push({
        kind: "briefing",
        key: "briefing",
        atMs: b.untilMs,
        slug: slug(),
        briefing: b,
      });
    }
    if (introShown) {
      extras.push({ kind: "intro", key: "intro", atMs: openedAt, slug: here() });
    }
    // Questions that block (atMs at the far end) stay last.
    const merged = [...seeds, ...extras].sort((a, b2) => a.atMs - b2.atMs);
    const today = now();
    // Whose a message is, said where the project changes: the bubbles
    // after it are the same project's until another one is named.
    let lastSlug: string | null = null;
    return merged.map((row, i) => {
      const prev = merged[i - 1];
      const next = merged[i + 1];
      const at = Math.min(row.atMs, today);
      const day = doppelDay(at, today);
      const joins = (a: RowSeed, b2: RowSeed) =>
        a.kind !== "job" &&
        b2.kind !== "job" &&
        sideOf(a) === sideOf(b2) &&
        a.slug === b2.slug &&
        Math.abs(Math.min(b2.atMs, today) - Math.min(a.atMs, today)) < RUN_MS;
      const spoken = sideOf(row) !== "event";
      const tag = spoken && row.slug !== lastSlug;
      if (spoken) lastSlug = row.slug;
      return {
        ...row,
        head: !prev || !joins(prev, row),
        tail: !next || !joins(row, next),
        tag,
        day: !prev || doppelDay(Math.min(prev.atMs, today), today) !== day ? day : null,
      } as Row;
    });
  });

  /** The live duty a message or a job is about while it waits for the user. */
  const owedDuty = (r: RowSeed): DoppelDuty | undefined => {
    if (r.kind === "job") {
      const view = viewOf(r.slug);
      const duty = view ? jobLine(r.job, view)?.duty : r.job.duty;
      return duty?.nextActor === "developer" ? duty : undefined;
    }
    if (r.kind !== "message") return undefined;
    const duty = doppelMessageDuty(r.message, viewOf(r.slug)?.duties);
    return duty?.nextActor === "developer" ? duty : undefined;
  };
  /** Whether a job waits for the user. */
  const jobNeeds = (r: Extract<RowSeed, { kind: "job" }>): boolean => {
    const view = viewOf(r.slug);
    return view ? doppelJobState(r.job, view) === "needs" : false;
  };
  /** Whether a row waits for the user. */
  const waits = (r: RowSeed): boolean =>
    (r.kind === "job" && jobNeeds(r)) ||
    r.kind === "checks" ||
    r.kind === "consent" ||
    r.kind === "offer" ||
    r.kind === "situation_question" ||
    r.kind === "text_approval" ||
    owedDuty(r) !== undefined ||
    (r.kind === "message" && workflowAsks(r.slug, r.message.seq) !== undefined);
  /** What still waits for the user where the chat shows, oldest first:
   *  pinned above the chat. */
  const pinned = createMemo(() => rows().filter(waits));
  /** The work doppel is doing where the chat shows, newest first. */
  const working = createMemo(() =>
    rows()
      .filter((r) => {
        if (r.kind !== "job") return false;
        const view = viewOf(r.slug);
        return view ? doppelJobState(r.job, view) === "working" : false;
      })
      .reverse(),
  );
  /** The projects where something waits for the user, shown or not. */
  const waitingIn = createMemo(
    () =>
      new Set(
        timeline()
          .filter(waits)
          .map((e) => e.slug),
      ),
  );
  const pinTitle = (r: Row): string =>
    r.kind === "job"
      ? (doppelJobTitle(r.job) ?? firstChars(r.job.messages.at(-1)?.text ?? "", 80))
      : r.kind === "message"
        ? (owedDuty(r)?.title ?? workflowPin(r.slug, r.message.seq))
        : r.kind === "checks"
          ? doppelChecksAsk(r.question)
          : r.kind === "consent"
            ? `The repository asks to run “${r.source.label}”`
            : r.kind === "offer"
              ? `May I ${DOPPEL_CAPABILITY_LABEL[r.offer.capability].replace(" it proposes", " I propose")} on my own?`
              : r.kind === "situation_question"
                ? r.question.text
                : r.kind === "text_approval"
                  ? r.approval.text
                  : "";
  const itemTitle = (view: DoppelView, id: string | undefined) =>
    id ? [...view.items, ...view.closed].find((i) => i.id === id)?.title : undefined;

  // ── Reply ────────────────────────────────────────────────────────────
  // Reply in a message's menu: what is written next answers that message,
  // in its project, and doppel answers with it in mind.
  /** What is being answered: a message by its seq, or a card whose line
   *  is gone by its id. */
  type ReplyingTo = { slug: string; text: string } & (
    | { seq: number; itemId?: undefined }
    | { seq?: undefined; itemId: string }
  );
  const [replying, setReplying] = createSignal<ReplyingTo | null>(null);
  const reply = (target: ReplyingTo) => {
    setReplying(target);
    queueMicrotask(() => composer?.focus());
  };
  /** Reply on a card answers the line that announced it, or the card
   *  itself once that line is gone. */
  const cardReply = (s: string, view: DoppelView, card: DoppelItem) => {
    const line = [...view.thread].reverse().find((m) => m.role === "event" && m.itemId === card.id);
    return () =>
      reply(
        line
          ? { slug: s, seq: line.seq, text: card.title }
          : { slug: s, itemId: card.id, text: card.title },
      );
  };
  /** The quote over a reply (the user's, or doppel's to the user): what it
   *  answers, unless that is the row right above it or the card the bubble
   *  names already. */
  const replyQuote = (row: Row): string | null => {
    if (row.kind !== "message") return null;
    const m = row.message;
    if (m.role === "event" || m.replyCertainty !== "explicit" || m.replyTo == null) return null;
    const view = viewOf(row.slug);
    if (!view || (m.itemId && itemTitle(view, m.itemId))) return null;
    const answered = [
      ...view.thread,
      ...(older()[row.slug] ?? []).flatMap((page) => page.messages),
    ].find((t) => t.seq === m.replyTo);
    if (!answered) return null;
    const all = rows();
    const above = all[all.findIndex((r) => r.key === row.key) - 1];
    if (above?.slug === row.slug) {
      if (above.kind === "message" && above.message.seq === answered.seq) return null;
      if (above.kind === "job" && above.job.messages.some((j) => j.seq === answered.seq)) {
        return null;
      }
      if (above.kind === "job" && above.job.item && above.job.item.id === answered.itemId) {
        return null;
      }
    }
    return firstChars(answered.text, 60);
  };
  // ── What was seen ────────────────────────────────────────────────────
  // Opening the chat is not reading it. A project counts as seen once its
  // content was on screen: one of its cards or questions, or (when it has
  // none) one of its messages. A card further up than the reader scrolled,
  // or another project's card while one project is shown alone, was not
  // seen. Without IntersectionObserver (tests, old webviews)
  // whatever is rendered counts as seen.
  const sawCards = new Map<string, Set<string>>();
  const sawCard = new Set<string>();
  const marked = new Set<string>();
  const due = new Set<string>();
  let flushQueued = false;
  const flushSeen = () => {
    flushQueued = false;
    for (const s of due) {
      const view = viewOf(s);
      const hasCards = waitingIn().has(s);
      if (!view || (hasCards && !sawCard.has(s))) continue;
      // Once per opening, and again for whatever arrives while it is open.
      if (marked.has(s) && view.unseen === 0) continue;
      marked.add(s);
      doppelTry(markDoppelSeen(s, [...(sawCards.get(s) ?? [])]));
    }
    due.clear();
  };
  const saw = (s: string, what: { card?: boolean; id?: string }) => {
    if (what.card) sawCard.add(s);
    if (what.id) {
      const ids = sawCards.get(s) ?? new Set<string>();
      ids.add(what.id);
      sawCards.set(s, ids);
    }
    due.add(s);
    if (!flushQueued) {
      flushQueued = true;
      queueMicrotask(flushSeen);
    }
  };
  const observed = new WeakMap<Element, { slug: string; card?: boolean; id?: string }>();
  const observer =
    typeof IntersectionObserver === "function"
      ? new IntersectionObserver(
          (entries) => {
            for (const e of entries) {
              // Half of it, or a few lines of something taller than the box.
              const visible =
                e.isIntersecting && (e.intersectionRatio >= 0.5 || e.intersectionRect.height >= 40);
              const what = visible ? observed.get(e.target) : undefined;
              if (what) saw(what.slug, what);
            }
          },
          { threshold: [0, 0.25, 0.5, 1] },
        )
      : undefined;
  onCleanup(() => observer?.disconnect());
  const rowEls = new Map<string, HTMLElement>();
  const seenAs = (row: Row): { card?: boolean; id?: string } | null => {
    switch (row.kind) {
      case "job": {
        const item = row.job.item;
        if (item && !row.job.closed && item.status === "open") return { card: true, id: item.id };
        return owedDuty(row) ? { card: true } : {};
      }
      case "checks":
      case "consent":
      case "offer":
      case "situation_question":
      case "text_approval":
        return { card: true };
      case "message":
        return owedDuty(row) ? { card: true } : {};
      default:
        return null;
    }
  };
  // A ref callback: it runs once per element, and what it reads later (in
  // the observer's callback) is read on purpose untracked.
  // oxlint-disable-next-line solid/reactivity
  const track = (row: Row) => (el: HTMLElement) => {
    rowEls.set(row.key, el);
    onCleanup(() => rowEls.delete(row.key));
    const what = seenAs(row);
    if (!what) return;
    if (!observer) {
      saw(row.slug, what);
      return;
    }
    observed.set(el, { slug: row.slug, ...what });
    observer.observe(el);
  };

  // ── Older messages ───────────────────────────────────────────────────
  const oldestSeq = (s: string): number => {
    const seqs = [
      ...(viewOf(s)?.thread ?? []),
      ...(older()[s] ?? []).flatMap((page) => page.messages),
    ].map((m) => m.seq);
    return seqs.length > 0 ? Math.min(...seqs) : 0;
  };
  /** Every shown project's conversation is shown from its first message. */
  const atStart = () =>
    shown().every((src) => {
      const s = src.view.projectSlug;
      return startOf()[s] === true || oldestSeq(s) === 0;
    });
  let loadingOlder = false;
  /** The page before what is shown, for each shown project that has more;
   *  the reader stays where they were. */
  const loadOlder = async () => {
    if (loadingOlder) return;
    const due = shown()
      .map((src) => src.view.projectSlug)
      .filter((s) => startOf()[s] !== true && oldestSeq(s) > 0)
      .map((s) => [s, oldestSeq(s)] as const);
    if (due.length === 0) return;
    loadingOlder = true;
    const box = scroller;
    const fromBottom = box ? box.scrollHeight - box.scrollTop : 0;
    const pages = await Promise.all(
      due.map(async ([s, before]) => [s, await loadDoppelThreadPage(s, before, PAGE)] as const),
    );
    batch(() => {
      for (const [s, page] of pages) {
        if (!page) continue;
        setOlder((o) => ({ ...o, [s]: [page, ...(o[s] ?? [])] }));
        if (page.atStart || page.messages.length === 0) {
          setStartOf((a) => ({ ...a, [s]: true as const }));
        }
      }
    });
    if (box) box.scrollTop = box.scrollHeight - fromBottom;
    loadingOlder = false;
  };

  // ── A message's ⋯ and a question's answers ───────────────────────────
  const runAction = (s: string, m: DoppelMessage, action: DoppelMessageAction) => {
    switch (action.id) {
      case "reply":
        reply({ slug: s, seq: m.seq, text: m.text });
        return;
      case "undo": {
        const effect = action.effect;
        if (!effect) return;
        void undoDoppelEffect(s, effect.id).then((r) => {
          if ("error" in r) setHint(r.error);
        });
        return;
      }
      case "send_again":
        void retryDoppelMessage(s, m.seq).then((error) => {
          if (error) setHint(error);
        });
        return;
      case "already_done":
      case "not_needed": {
        const duty = action.duty;
        if (!duty) return;
        doppelTry(
          doppelDutySettle(s, duty.id, action.id === "already_done" ? "done" : "drop"),
          "save that",
          setHint,
        );
        return;
      }
      // A work duty's own entries (plan 60).
      case "copy_reply": {
        const duty = action.duty;
        if (!duty) return;
        // Started inside the click: WebKit allows the write only then.
        void writePendingText(actDoppelDuty(s, duty.id, "copy_reply")).then(
          () => setHint("Copied the draft reply."),
          (e: unknown) => setHint(`Could not copy the draft: ${doppelReason(e)}`),
        );
        return;
      }
      case "samples": {
        const duty = action.duty;
        if (!duty?.target || !duty.sig) return;
        setSamples({ slug: s, seq: m.seq, lines: null });
        void doppelLogSamples(s, duty.target, duty.sig).then((lines) =>
          setSamples((cur) => (cur?.slug === s && cur.seq === m.seq ? { ...cur, lines } : cur)),
        );
        return;
      }
      case "choose": {
        const duty = action.duty;
        if (!duty || !action.arg) return;
        void actDoppelDuty(s, duty.id, "choose", action.arg).then(
          (said) => setHint(said || null),
          (e: unknown) => setHint(`Could not do that: ${doppelReason(e)}`),
        );
        return;
      }
      case "investigate":
      case "fix":
      case "schedule":
      case "hold":
      case "cleanup":
      case "delete_branches":
      case "show_findings":
      case "explore": {
        const duty = action.duty;
        if (!duty) return;
        void actDoppelDuty(s, duty.id, action.id, action.index?.toString()).then(
          (said) => setHint(said || null),
          (e: unknown) => setHint(`Could not do that: ${doppelReason(e)}`),
        );
        return;
      }
    }
  };
  const answer = (s: string, effect: DoppelEffect, choice: DoppelEffectChoice["choice"]) => {
    if (confirming().has(effect.id)) return;
    setConfirming((a) => new Set([...a, effect.id]));
    void confirmDoppelEffect(s, effect.id, choice).then((r) => {
      setConfirming((a) => new Set([...a].filter((id) => id !== effect.id)));
      if ("error" in r) setHint(r.error);
    });
  };

  const toEnd = (smooth = false) => {
    const box = scroller;
    if (!box) return;
    if (smooth && typeof box.scrollTo === "function") {
      box.scrollTo({ top: box.scrollHeight, behavior: "smooth" });
    } else {
      box.scrollTop = box.scrollHeight;
    }
    setAtEnd(true);
  };
  onMount(() => {
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    onCleanup(() => clearInterval(timer));
    // Start at the newest message; from then on only follow new ones when
    // the reader is already at the end.
    toEnd();
    settled = true;
    if (props.focusComposer) composer?.focus();
  });
  createEffect(
    on(
      () => [rows().length, outgoing(), sending(), busyHere()?.kind] as const,
      () => {
        if (atEnd()) queueMicrotask(() => toEnd());
      },
      { defer: true },
    ),
  );
  /** Older pages, a few at most, while the conversation does not fill the
   *  box: there is no scrolling up to load them then. */
  const fillUp = async () => {
    for (let i = 0; i < 4; i++) {
      const box = scroller;
      if (!box || box.scrollHeight - box.clientHeight >= NEAR_TOP_PX || atStart()) return;
      await loadOlder();
    }
  };
  /** Read from the newest message, the way the chat opens. */
  const readFromEnd = () => {
    toEnd();
    void fillUp();
  };
  // Another project shown alone, or every project again.
  createEffect(
    on(
      narrowed,
      () => {
        setPinIndex(0);
        queueMicrotask(readFromEnd);
      },
      { defer: true },
    ),
  );
  // The message box grows with what is typed, up to a few lines.
  createEffect(() => {
    draft();
    if (!composer) return;
    composer.style.height = "auto";
    composer.style.height = `${Math.min(composer.scrollHeight, 120)}px`;
  });

  /** Bring the next thing that waits for the user into view. */
  const showPinned = () => {
    const list = pinned();
    if (list.length === 0) return;
    const row = list[pinIndex() % list.length]!;
    setPinIndex((i) => (i + 1) % list.length);
    const el = rowEls.get(row.key);
    if (el && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "center", behavior: "smooth" });
    }
  };
  createEffect(() => {
    if (pinIndex() >= pinned().length) setPinIndex(0);
  });

  // ── @project ─────────────────────────────────────────────────────────
  // One chat for every project: a message goes to the project it names
  // with `@`, else to the active one.
  const projects = () => sources().map((src) => src.project);
  const [caret, setCaret] = createSignal(0);
  const [mentionIndex, setMentionIndex] = createSignal(0);
  const [mentionClosed, setMentionClosed] = createSignal(false);
  // Only an `@` the message starts with names where it goes.
  const mentionQuery = () => /^\s*@([\w.-]*)$/.exec(draft().slice(0, caret()))?.[1];
  /** "All projects", as the @ list offers it. */
  const ALL = { all: true } as const;
  type Mention = ProjectListItem | typeof ALL;
  const mentionMatches = createMemo((): Mention[] => {
    const query = mentionQuery()?.toLowerCase();
    if (query === undefined || mentionClosed()) return [];
    const all: Mention[] = projects().length > 1 && "all".startsWith(query) ? [ALL] : [];
    return [
      ...all,
      ...projects().filter(
        (p) => p.slug.toLowerCase().includes(query) || p.name.toLowerCase().includes(query),
      ),
    ].slice(0, 6);
  });
  const pickMention = (choice: Mention) => {
    const name = "all" in choice ? "all" : choice.slug;
    // Another project than the one answered: no longer an answer.
    const answering = replying();
    if (answering && ("all" in choice || answering.slug !== choice.slug)) setReplying(null);
    const query = mentionQuery() ?? "";
    const start = caret() - query.length - 1;
    const text = `${draft().slice(0, start)}@${name} ${draft().slice(caret())}`;
    const at = start + name.length + 2;
    setDraft(text);
    setCaret(at);
    queueMicrotask(() => {
      composer?.focus();
      composer?.setSelectionRange(at, at);
    });
  };
  /** Where what is written goes: see `doppelDestination`. */
  const destination = (text: string) =>
    doppelDestination({ text, reply: replying(), active: here(), projects: projects() });
  /** The line above the message box. */
  const toLine = () => {
    const to = destination(draft());
    return to.scope === "all"
      ? "To doppel · all projects"
      : `To doppel · ${sourceOf(to.slug)?.project.name ?? to.slug}`;
  };

  const lastSeq = (s: string) =>
    (viewOf(s)?.thread ?? []).reduce((max, m) => Math.max(max, m.seq), 0);
  // The thread has what was sent once it holds a newer message of the user's.
  const outgoingShown = () => {
    const out = outgoing();
    if (!out) return null;
    const arrived = (viewOf(out.to)?.thread ?? []).some(
      (m) => m.role === "user" && m.seq > out.afterSeq,
    );
    return arrived ? null : out;
  };
  const send = async () => {
    const text = draft().trim();
    if (!text || sending()) return;
    // Where it goes, decided now.
    const { slug: to, scope } = destination(text);
    const from = slug();
    const answering = replying();
    const replyTo =
      answering && answering.slug === to
        ? answering.seq != null
          ? { seq: answering.seq }
          : { itemId: answering.itemId }
        : undefined;
    // Written to another project than the one shown alone: that one is
    // shown now, so the answer is not out of sight.
    if (narrowed() !== null && to !== narrowed()) showDoppelProject(to);
    setOutgoing({ text, to, afterSeq: lastSeq(to) });
    setDraft("");
    setReplying(null);
    setSending(true);
    setHint(null);
    toEnd();
    const sent = await sendToDoppel({ slug: to, scope, text, replyTo });
    const skip = sent && "skip" in sent ? sent.skip : null;
    setSending(false);
    setOutgoing(null);
    if (skip) {
      // Nothing was stored: give the text back, where it was written,
      // still as the answer it was.
      if (slug() === from) {
        setDraft(text);
        if (!replying()) setReplying(answering);
      } else setDoppelDraft(from, text);
      const name = to === here() ? "" : `${sourceOf(to)?.project.name ?? to}: `;
      setHint(`${name}${doppelSkipLabel(skip)}`);
    }
  };

  const statusLine = () => {
    const at = busyAt();
    if (at) return `${multi() ? `${at.project.name} · ` : ""}${doppelActivityPhrase(at.activity)}`;
    return multi() ? `watching ${sources().length} projects` : doppelStatusLine(v());
  };
  const paused = () => hereView().paused || hereView().projectConfig?.paused === true;

  // Rows are looked up by key, so a row keeps its element (and a card its
  // unfolded details) while the conversation around it changes.
  const rowByKey = createMemo(() => new Map(rows().map((r) => [r.key, r])));
  const RowView: Component<{ row: Row }> = (p) => {
    const row = () => p.row;
    const src = () => sourceOf(row().slug);
    const as = <K extends Row["kind"]>(kind: K) => {
      const r = row();
      return r.kind === kind ? (r as Extract<Row, { kind: K }>) : false;
    };
    return (
      <>
        <Show when={row().day}>
          {(day) => (
            <li class="py-1" data-testid="doppel-day">
              <Notice>{day()}</Notice>
            </li>
          )}
        </Show>
        <li
          ref={track(row())}
          class="doppel-row"
          classList={{ "mt-0.5": !row().head, "mt-2.5": row().head }}
          data-arrived={settled ? "" : undefined}
          data-kind={row().kind}
        >
          {/* Whose message it is, where the project changes: one chat speaks for every project. */}
          <Show when={row().tag && row().kind !== "job" && mixed() && src()}>
            {(s) => (
              <p
                class="mb-1 flex items-center gap-1 text-[11px] font-medium text-foreground-subtle"
                classList={{
                  "justify-end": sideOf(row()) === "user",
                  "pl-[30px]": sideOf(row()) !== "user",
                }}
                data-testid="doppel-project-tag"
                data-project={s().project.slug}
              >
                <span class="font-mono font-semibold" style={{ color: s().project.color }}>
                  {s().project.sigil}
                </span>
                {s().project.name}
              </p>
            )}
          </Show>
          <Switch>
            <Match when={as("message")}>
              {(r) => {
                const m = () => r().message;
                const actions = createMemo(() =>
                  doppelMessageActions(m(), r().effects, {
                    project: src()?.project.name ?? row().slug,
                    duties: viewOf(row().slug)?.duties,
                  }),
                );
                // A question to take over recurring work: Yes and No under it,
                // the rest in its menu, the failures behind it unfolded there.
                const asked = () => doppelResponsibilityAsked(doppelWorkflow(row().slug), m().seq);
                const [behind, setBehind] = createSignal(false);
                const workflowMenu = () => {
                  const question = asked();
                  return question !== undefined && doppelWorkflowHasMenu(question, true);
                };
                const menu = () =>
                  actions().length > 0 || workflowMenu()
                    ? () => (
                        <>
                          <For each={actions()}>
                            {(a) => (
                              <DropdownMenuItem
                                class="text-[13px]"
                                onSelect={() => runAction(row().slug, m(), a)}
                              >
                                {a.label}
                              </DropdownMenuItem>
                            )}
                          </For>
                          <Show when={workflowMenu() && asked()}>
                            {(question) => (
                              <>
                                <Show when={actions().length > 0}>
                                  <DropdownMenuSeparator />
                                </Show>
                                <DoppelWorkflowMenuItems
                                  slug={row().slug}
                                  responsibility={question()}
                                  onHint={setHint}
                                  behind={{ shown: behind(), toggle: () => setBehind((o) => !o) }}
                                />
                              </>
                            )}
                          </Show>
                        </>
                      )
                    : undefined;
                // ⋯ Show examples on this message: a popover by it.
                let anchor: HTMLDivElement | undefined;
                const examples = () => {
                  const shown = samples();
                  return shown?.slug === row().slug && shown.seq === m().seq ? shown : undefined;
                };
                const examplesPopover = () => (
                  <Show when={examples()}>
                    {(shown) => (
                      <DoppelSamples
                        lines={shown().lines}
                        anchor={() => anchor}
                        onClose={() => setSamples(null)}
                      />
                    )}
                  </Show>
                );
                // A question about a change: its answers, then what it got.
                const asking = () =>
                  r().effects.filter((e) => e.state === "awaiting" && e.choices.length > 0);
                // A fix's commit waiting for the user's Allow before raum pushes it.
                const publish = () => {
                  const duty = doppelMessageDuty(m(), viewOf(row().slug)?.duties);
                  return doppelPublishQuestion(duty) ? duty : undefined;
                };
                // Something doppel follows that a fix would settle: it asks.
                const fixDuty = () => {
                  const view = viewOf(row().slug);
                  const duty = doppelMessageDuty(m(), view?.duties);
                  const question = doppelDutyFixQuestion(duty, view);
                  return duty && question ? { duty, question } : undefined;
                };
                const dutyAct = (duty: DoppelDuty, action: "fix" | "hold") =>
                  void actDoppelDuty(row().slug, duty.id, action).then(
                    (said) => setHint(said || null),
                    (e: unknown) => setHint(`Could not do that: ${doppelReason(e)}`),
                  );
                const outcomes = () => {
                  const said = r().effects.flatMap((e) =>
                    e.state !== "awaiting" && e.outcome ? [e.outcome] : [],
                  );
                  const got = asked();
                  const answered = got ? doppelResponsibilityAnswer(got) : undefined;
                  return answered ? [...said, answered] : said;
                };
                return (
                  <Show
                    when={m().role !== "event"}
                    fallback={
                      <div
                        ref={(el) => (anchor = el)}
                        class="flex items-center justify-center gap-1"
                        data-testid="doppel-message"
                        data-role="event"
                      >
                        <Notice inline>
                          <Show when={tag(row().slug)}>{(name) => <>{name()} · </>}</Show>
                          <Inline text={m().text} projects={projects()} />
                        </Notice>
                        <Show when={mergeLineOf(src()?.view.merges, m().seq)}>
                          {(line) => <MergeUndo slug={row().slug} line={line()} />}
                        </Show>
                        <Show when={menu()}>
                          {(items) => (
                            <DropdownMenu placement="bottom-start">
                              <DropdownMenuTrigger
                                as="button"
                                type="button"
                                class="flex size-5 shrink-0 items-center justify-center rounded-md text-foreground-dim transition-colors hover:bg-hover hover:text-foreground focus-ring"
                                aria-label="Message actions"
                                data-testid="doppel-message-menu"
                              >
                                <MoreGlyph class="size-3" />
                              </DropdownMenuTrigger>
                              <DropdownMenuPortal>
                                <DropdownMenuContent class="ui-sans min-w-56">
                                  {items()()}
                                </DropdownMenuContent>
                              </DropdownMenuPortal>
                            </DropdownMenu>
                          )}
                        </Show>
                        {examplesPopover()}
                      </div>
                    }
                  >
                    <div
                      ref={(el) => (anchor = el)}
                      data-testid="doppel-message"
                      data-role={m().role}
                    >
                      <Bubble
                        side={m().role === "user" ? "user" : "doppel"}
                        tail={row().tail}
                        menu={menu()}
                        choices={
                          publish() ? (
                            <AllowChoices
                              what="pushing this commit"
                              onAnswer={(allow) =>
                                void answerDoppelPublish(row().slug, publish()!.id, allow).then(
                                  setHint,
                                )
                              }
                            />
                          ) : fixDuty() ? (
                            <Choices
                              what={fixDuty()!.duty.title}
                              choices={[
                                { label: "Fix it", run: () => dutyAct(fixDuty()!.duty, "fix") },
                                ...(fixDuty()!.duty.actions.includes("hold")
                                  ? [
                                      {
                                        label: "Not now",
                                        run: () => dutyAct(fixDuty()!.duty, "hold"),
                                      },
                                    ]
                                  : []),
                              ]}
                            />
                          ) : asking().length > 0 ? (
                            <For each={asking()}>
                              {(e) => (
                                <Choices
                                  what={e.line}
                                  disabled={confirming().has(e.id)}
                                  choices={e.choices.map((c) => ({
                                    label: c.label,
                                    run: () => answer(row().slug, e, c.choice),
                                  }))}
                                />
                              )}
                            </For>
                          ) : workflowAsks(row().slug, m().seq) ? (
                            <Choices
                              what={doppelWorkflowAbout(asked()!)}
                              disabled={doppelWorkflowPending(asked()!.id)}
                              choices={doppelWorkflowChoices(row().slug, asked()!, setHint)}
                            />
                          ) : undefined
                        }
                        note={outcomes().length > 0 ? outcomes().join(" ") : undefined}
                      >
                        <Show when={replyQuote(row())}>
                          {(quote) => (
                            <span
                              class="mb-1 block truncate text-[11px] opacity-70"
                              data-testid="doppel-reply-quote"
                            >
                              ↪ {quote()}
                            </span>
                          )}
                        </Show>
                        <Show when={src() && itemTitle(src()!.view, m().itemId)}>
                          {(title) => (
                            <span
                              class="mb-1 block truncate border-l-2 border-current pl-1.5 text-[11px] opacity-70"
                              title={title()}
                            >
                              {title()}
                            </span>
                          )}
                        </Show>
                        <span class="whitespace-pre-wrap break-words">
                          <Inline text={m().text} projects={projects()} />
                        </span>
                        <Show when={behind() && asked()}>
                          {(question) => (
                            <DoppelWorkflowEvidence responsibility={question()} now={now()} />
                          )}
                        </Show>
                        <Show when={fixDuty()}>
                          {(ask) => (
                            <>
                              <Show when={(ask().duty.fixes ?? []).length > 0}>
                                <ul class="mt-1.5 text-[12px]" data-testid="doppel-fix-choices">
                                  <For each={ask().duty.fixes}>
                                    {(fix) => (
                                      <li
                                        classList={{ "line-through opacity-60": fix.leftOut }}
                                        data-left-out={fix.leftOut ? "" : undefined}
                                      >
                                        <Inline text={`\`${fix.package}\``} /> to {fix.to} ·{" "}
                                        {fix.severity}
                                      </li>
                                    )}
                                  </For>
                                </ul>
                              </Show>
                              <span
                                class="mt-1.5 block text-[12px]"
                                data-testid="doppel-fix-question"
                              >
                                <Inline text={ask().question} />
                              </span>
                            </>
                          )}
                        </Show>
                      </Bubble>
                      {examplesPopover()}
                    </div>
                  </Show>
                );
              }}
            </Match>
            <Match when={as("job")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => {
                    const job = () => r().job;
                    const line = createMemo(() => jobLine(job(), s().view));
                    // A card answers Reply itself; a duty's newest line does.
                    const lineActions = createMemo(() => {
                      const l = line();
                      if (!l) return [];
                      return doppelMessageActions(l.message, [], {
                        project: s().project.name,
                        duties: s().view.duties,
                      }).filter((a) => !(job().item && a.id === "reply"));
                    });
                    const dutyAct = (duty: DoppelDuty, action: "fix" | "hold") =>
                      void actDoppelDuty(row().slug, duty.id, action).then(
                        (said) => setHint(said || null),
                        (e: unknown) => setHint(`Could not do that: ${doppelReason(e)}`),
                      );
                    // Something doppel follows that a fix would settle: it asks.
                    const fixAsk = () => {
                      const duty = line()?.duty;
                      const question = doppelDutyFixQuestion(duty, s().view);
                      return duty && question ? { duty, question } : undefined;
                    };
                    // A fix's commit waiting for the user's Allow before raum pushes it.
                    const publishing = () => {
                      const duty = line()?.duty;
                      return duty && doppelPublishQuestion(duty) ? duty : undefined;
                    };
                    const lineChoices = () => {
                      const duty = publishing();
                      if (duty) {
                        return (
                          <AllowChoices
                            what="pushing this commit"
                            onAnswer={(allow) =>
                              void answerDoppelPublish(row().slug, duty.id, allow).then(setHint)
                            }
                          />
                        );
                      }
                      const ask = fixAsk();
                      if (!ask) return undefined;
                      return (
                        <Choices
                          what={ask.duty.title}
                          choices={[
                            { label: "Fix it", run: () => dutyAct(ask.duty, "fix") },
                            ...(ask.duty.actions.includes("hold")
                              ? [{ label: "Not now", run: () => dutyAct(ask.duty, "hold") }]
                              : []),
                          ]}
                        />
                      );
                    };
                    // What a learned responsibility did about this failure: said
                    // on the job, its actions in the job's menu.
                    const owned = createMemo(() =>
                      doppelResponsibilityOfJob(doppelWorkflow(row().slug), job()),
                    );
                    const more = () => {
                      const o = owned();
                      return o && doppelResponsibilityMenu(o.responsibility).length > 0
                        ? () => (
                            <DoppelWorkflowMenuItems
                              slug={row().slug}
                              responsibility={o.responsibility}
                              onHint={setHint}
                            />
                          )
                        : undefined;
                    };
                    const lineDetail = () => (
                      <>
                        <Show when={owned()}>
                          {(o) => (
                            <DoppelWorkflowJobNote
                              responsibility={o().responsibility}
                              run={o().run}
                            />
                          )}
                        </Show>
                        {fixDetail()}
                      </>
                    );
                    const fixDetail = () => (
                      <Show when={fixAsk()}>
                        {(ask) => (
                          <>
                            <Show when={(ask().duty.fixes ?? []).length > 0}>
                              <ul class="mt-1.5 text-[12.5px]" data-testid="doppel-fix-choices">
                                <For each={ask().duty.fixes}>
                                  {(fix) => (
                                    <li
                                      classList={{ "line-through opacity-60": fix.leftOut }}
                                      data-left-out={fix.leftOut ? "" : undefined}
                                    >
                                      <Inline text={`\`${fix.package}\``} /> to {fix.to} ·{" "}
                                      {fix.severity}
                                    </li>
                                  )}
                                </For>
                              </ul>
                            </Show>
                            <p
                              class="mt-2.5 text-[13.5px] text-foreground"
                              data-testid="doppel-fix-question"
                            >
                              <Inline text={ask().question} />
                            </p>
                          </>
                        )}
                      </Show>
                    );
                    // ⋯ Show examples on one of its lines: a popover by the job.
                    let anchor: HTMLDivElement | undefined;
                    const examples = () => {
                      const shown = samples();
                      return shown?.slug === row().slug &&
                        job().messages.some((m) => m.seq === shown.seq)
                        ? shown
                        : undefined;
                    };
                    const onLineAction = (m: DoppelMessage, a: DoppelMessageAction) =>
                      runAction(row().slug, m, a);
                    return (
                      <div
                        ref={(el) => (anchor = el)}
                        data-testid={job().item ? "doppel-item" : "doppel-duty"}
                        data-status={job().item?.status}
                      >
                        <Show
                          when={job().item}
                          fallback={
                            <DutyJob
                              job={job()}
                              view={s().view}
                              project={s().project}
                              named={mixed()}
                              atMs={row().atMs}
                              now={now()}
                              projects={projects()}
                              lineActions={lineActions}
                              onLineAction={onLineAction}
                              lineChoices={lineChoices}
                              lineDetail={lineDetail}
                              more={more()}
                            />
                          }
                        >
                          {(item) => (
                            <CardJob
                              job={job()}
                              item={item()}
                              view={s().view}
                              project={s().project}
                              named={mixed()}
                              atMs={row().atMs}
                              now={now()}
                              projects={projects()}
                              onHint={setHint}
                              onReply={cardReply(row().slug, s().view, item())}
                              lineActions={lineActions}
                              onLineAction={onLineAction}
                              lineChoices={lineChoices}
                              lineDetail={lineDetail}
                              more={more()}
                            />
                          )}
                        </Show>
                        <Show when={examples()}>
                          {(shown) => (
                            <DoppelSamples
                              lines={shown().lines}
                              anchor={() => anchor}
                              onClose={() => setSamples(null)}
                            />
                          )}
                        </Show>
                      </div>
                    );
                  }}
                </Show>
              )}
            </Match>
            <Match when={as("checks")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-checks" data-question={r().question.id}>
                      <ChecksBubble
                        question={r().question}
                        view={s().view}
                        tail={row().tail}
                        onHint={setHint}
                      />
                    </div>
                  )}
                </Show>
              )}
            </Match>
            <Match when={as("offer")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-offer" data-capability={r().offer.capability}>
                      <OfferBubble
                        offer={r().offer}
                        view={s().view}
                        tail={row().tail}
                        onHint={setHint}
                      />
                    </div>
                  )}
                </Show>
              )}
            </Match>
            <Match when={as("situation_question")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-situation-question" data-question={r().question.id}>
                      <SituationQuestionBubble
                        question={r().question}
                        view={s().view}
                        tail={row().tail}
                        projects={projects()}
                        onHint={setHint}
                      />
                    </div>
                  )}
                </Show>
              )}
            </Match>
            <Match when={as("text_approval")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-text-approval" data-path={r().approval.path}>
                      <TextApprovalBubble
                        approval={r().approval}
                        view={s().view}
                        tail={row().tail}
                        projects={projects()}
                        onHint={setHint}
                      />
                    </div>
                  )}
                </Show>
              )}
            </Match>
            <Match when={as("consent")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-consent" data-source={r().source.id}>
                      <ConsentBubble
                        source={r().source}
                        view={s().view}
                        tail={row().tail}
                        onHint={setHint}
                      />
                    </div>
                  )}
                </Show>
              )}
            </Match>
            <Match when={as("briefing")}>
              {(r) => (
                <div data-testid="doppel-chat-briefing">
                  <Bubble side="doppel" tail={row().tail} wide>
                    <button
                      type="button"
                      class="flex w-full items-start gap-1 text-left focus-ring"
                      aria-expanded={briefingOpen()}
                      onClick={() => setBriefingOpen((o) => !o)}
                    >
                      <span class="min-w-0 flex-1">{doppelBriefingSummary(r().briefing)}</span>
                      <Dynamic
                        component={briefingOpen() ? ChevronDownIcon : ChevronRightIcon}
                        class="mt-0.5 size-3.5 shrink-0 text-muted-foreground"
                      />
                    </button>
                    <Show when={briefingOpen()}>
                      <div class="mt-2">
                        <DoppelBriefingView briefing={r().briefing} onAction={setHint} />
                      </div>
                    </Show>
                  </Bubble>
                </div>
              )}
            </Match>
            <Match when={row().kind === "intro"}>
              <div data-testid="doppel-intro">
                <Bubble side="doppel" tail={row().tail} wide>
                  <p>
                    Hi, I'm doppel, a second you for what you do not get to. I read what your
                    sessions finish with, check GitHub through your <code>gh</code> login and look
                    up your dependencies, and I write here when something needs you. How much I do
                    on my own is yours to set for each stage of your work; until then, anything that
                    changes code, runs a command against your infrastructure or uses a stronger
                    model waits for your click.
                  </p>
                  <DoppelDisclaimer class="mt-1.5" />
                </Bubble>
              </div>
            </Match>
          </Switch>
          {/* When a run was said, once, under its last bubble. */}
          <Show
            when={
              row().tail && row().kind !== "job" && row().atMs <= now() && sideOf(row()) !== "event"
            }
          >
            <p
              class="mt-0.5 text-[10px] text-muted-foreground"
              classList={{
                "text-right": sideOf(row()) === "user",
                "pl-[30px]": sideOf(row()) !== "user",
              }}
            >
              {doppelClock(row().atMs)}
            </p>
          </Show>
        </li>
      </>
    );
  };
  const renderRow = (key: string) => (
    <Show when={rowByKey().get(key)}>{(row) => <RowView row={row()} />}</Show>
  );

  // ── doppel's panel ─────────────────────────────────────────────────
  // It takes the left sidebar while the chat is shown; with the sidebar
  // collapsed or hidden there is no room for it, and a header and the
  // pinned line take its place.
  onMount(() => onCleanup(askDoppelRail()));
  const railed = () => doppelRailHost() !== null;

  /** Bring a row into view, from the panel's list of what waits. */
  const showRow = (key: string) => {
    const el = rowEls.get(key);
    if (el && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "center", behavior: "smooth" });
    }
  };

  /** Show one project alone, or every project with `null`: from the
   *  panel's projects or the header's menu. An answer to another project's
   *  message is no longer one. */
  const showProject = (only: string | null) => {
    const answering = replying();
    if (only !== null && answering && answering.slug !== only) setReplying(null);
    showDoppelProject(only);
  };
  const narrowedProject = () => {
    const only = narrowed();
    return only ? sourceOf(only)?.project : undefined;
  };
  /** A project's mark, in its colour: in a column of marks, or `inline`
   *  beside its name. */
  const Sigil = (p: { project: ProjectListItem; inline?: boolean }) => (
    <span
      class="shrink-0 text-center font-mono font-semibold"
      classList={{ "w-4": !p.inline }}
      style={{ color: p.project.color }}
      aria-hidden="true"
    >
      {p.project.sigil}
    </span>
  );

  const presence = () => doppelPresence(v());
  const faceMood = () => doppelMood(presence(), busy(), { activityFirst: true });
  const Elapsed = () => (
    <Show when={busy() && busy()!.startedAtMs > 0}>
      <DoppelElapsed since={busy()!.startedAtMs} class="shrink-0 font-mono text-[10.5px]" />
    </Show>
  );
  const SettingsButton = (p: { class?: string }) => (
    <button
      type="button"
      class={`${ICON_BUTTON} ${p.class ?? ""}`}
      aria-label="doppel settings"
      title="doppel settings"
      data-testid="doppel-settings"
      onClick={openDoppelSettings}
    >
      <GearGlyph />
    </button>
  );

  return (
    <div
      class="doppel-chat flex h-full w-full text-[14px]"
      data-testid="doppel-panel"
      data-project={props.project.slug}
      data-rail={railed() ? "" : undefined}
    >
      <div class="flex min-w-0 flex-1 flex-col">
        <Show when={!railed()}>
          <header class="flex shrink-0 items-center gap-3 border-b border-border-subtle px-4 py-2.5">
            <span
              class="grid size-10 shrink-0 place-items-center text-foreground"
              classList={{ "opacity-60": presence() === "paused" }}
              data-testid="doppel-face"
              data-presence={presence()}
              aria-hidden="true"
            >
              <DoppelFigure class="size-9" mood={faceMood()} reacts />
            </span>
            <div class="min-w-0 flex-1">
              <p class="flex items-center gap-1.5">
                <span class="text-[15px] font-semibold tracking-tight text-foreground">doppel</span>
                <DoppelPreviewTag />
              </p>
              <p
                class="flex min-w-0 items-center gap-1 text-[12px] text-muted-foreground"
                aria-live="polite"
              >
                <span class="min-w-0 truncate" data-testid="doppel-status">
                  {statusLine()}
                </span>
                <Elapsed />
              </p>
            </div>
            {/* Which projects the chat shows, where the sidebar has no room
                for doppel's panel. */}
            <Show when={multi()}>
              <DropdownMenu placement="bottom-end">
                <DropdownMenuTrigger
                  as="button"
                  type="button"
                  class="flex h-7 min-w-0 max-w-[200px] items-center gap-1.5 rounded-md px-2 text-[12.5px] text-muted-foreground transition-colors hover:bg-hover hover:text-foreground focus-ring"
                  aria-label="Projects shown"
                  data-testid="doppel-shown"
                >
                  <Show
                    when={narrowedProject()}
                    fallback={<span class="truncate">All projects</span>}
                  >
                    {(p) => (
                      <>
                        <Sigil project={p()} inline />
                        <span class="truncate text-foreground">{p().name}</span>
                      </>
                    )}
                  </Show>
                  <ChevronDownIcon class="size-3.5 shrink-0" />
                </DropdownMenuTrigger>
                <DropdownMenuPortal>
                  <DropdownMenuContent class="ui-sans min-w-48">
                    <DropdownMenuItem class="text-[13px]" onSelect={() => showProject(null)}>
                      <span class="w-4 shrink-0" aria-hidden="true" />
                      <span class="min-w-0 flex-1 truncate">All projects</span>
                      <Show when={narrowed() === null}>
                        <CheckIcon class="size-3.5" />
                      </Show>
                    </DropdownMenuItem>
                    <DropdownMenuSeparator />
                    <For each={sources()}>
                      {(src) => (
                        <DropdownMenuItem
                          class="text-[13px]"
                          onSelect={() => showProject(src.project.slug)}
                        >
                          <Sigil project={src.project} />
                          <span class="min-w-0 flex-1 truncate">{src.project.name}</span>
                          <Show when={narrowed() === src.project.slug}>
                            <CheckIcon class="size-3.5" />
                          </Show>
                        </DropdownMenuItem>
                      )}
                    </For>
                  </DropdownMenuContent>
                </DropdownMenuPortal>
              </DropdownMenu>
            </Show>
            <SettingsButton />
          </header>

          {/* What waits for you, pinned: a click brings the next one into view. */}
          <Show when={pinned().length > 0}>
            <button
              type="button"
              class="flex shrink-0 items-center gap-2.5 border-b border-border-subtle px-4 py-2 text-left hover:bg-hover focus-ring"
              title="Show the next one"
              data-testid="doppel-pinned"
              onClick={showPinned}
            >
              <span class="shrink-0 rounded-md bg-selected px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-foreground">
                {pinned().length}
              </span>
              <span class="min-w-0 flex-1">
                <span class="block text-[11.5px] text-muted-foreground">
                  {pinned().length === 1 ? "needs you" : "need you"}
                </span>
                <span class="block truncate text-[13px] text-foreground">
                  {pinTitle(pinned()[pinIndex() % pinned().length]!)}
                </span>
              </span>
              <ChevronRightIcon class="size-3.5 shrink-0 text-muted-foreground" />
            </button>
          </Show>
        </Show>

        {/* One project shown alone, said over the conversation where the
            panel in the sidebar picked it (without it, the header's menu
            says it). */}
        <Show when={railed() && narrowedProject()}>
          {(p) => (
            <p
              class="flex shrink-0 items-center justify-center gap-1.5 border-b border-border-subtle px-4 py-1.5 text-[12px] text-muted-foreground"
              data-testid="doppel-narrowed"
            >
              <Sigil project={p()} inline />
              <span class="min-w-0 truncate">Only {p().name}</span>
              <span aria-hidden="true">·</span>
              <button
                type="button"
                class={`shrink-0 ${LINK}`}
                data-testid="doppel-show-all"
                onClick={() => showProject(null)}
              >
                Show all projects
              </button>
            </p>
          )}
        </Show>

        <div class="relative min-h-0 flex-1">
          <div
            ref={(el) => (scroller = el)}
            class="h-full overflow-y-auto"
            data-testid="doppel-thread"
            onScroll={(e) => {
              const box = e.currentTarget;
              setAtEnd(box.scrollHeight - box.scrollTop - box.clientHeight < NEAR_END_PX);
              if (box.scrollTop < NEAR_TOP_PX) void loadOlder();
            }}
          >
            <Show when={rows().length === 0 && !outgoingShown()}>
              <div
                class="flex h-full flex-col items-center justify-center gap-3 px-8 text-center"
                data-testid="doppel-empty-chat"
              >
                <Show when={!railed()}>
                  <DoppelFigure class="w-20 text-foreground" depth={3} mood="idle" still />
                </Show>
                <p class="max-w-[340px] text-[14px] leading-relaxed text-muted-foreground">
                  Ask doppel to look into something, or tell it what to stop flagging.
                </p>
              </div>
            </Show>
            <div class="mx-auto w-full max-w-[760px] px-5 py-4">
              <ol aria-label="Conversation">
                <Show when={rows().length > 0 && Object.keys(startOf()).length > 0 && atStart()}>
                  <li class="doppel-row mt-2.5" data-testid="doppel-start">
                    <Notice>Start of your conversation with doppel</Notice>
                  </li>
                </Show>
                <For each={rows().map((r) => r.key)}>{renderRow}</For>
                {/* Results doppel owns ("get 0.3.0 ready for release"): one
                    job each that changes in place; mounting only reads them. */}
                <DoppelOutcomeJobs
                  projects={shown().map((s) => s.project)}
                  named={mixed()}
                  now={now()}
                  onHint={setHint}
                />
                <Show when={outgoingShown()}>
                  {(out) => (
                    <li class="doppel-row mt-3" data-arrived="" data-testid="doppel-outgoing">
                      <Bubble side="user" tail>
                        <span class="whitespace-pre-wrap break-words">
                          <Inline text={out().text} projects={projects()} />
                        </span>
                      </Bubble>
                    </li>
                  )}
                </Show>
                <Show when={sending() || busyHere()}>
                  <li
                    class="doppel-row mt-3 flex items-end gap-1.5"
                    data-arrived=""
                    data-testid="doppel-thread-busy"
                  >
                    <span class="mb-0.5 flex size-6 shrink-0 items-center justify-center text-foreground">
                      <DoppelFigure class="size-6" mood="idle" still />
                    </span>
                    <span class="doppel-bubble" data-side="doppel" data-tail="">
                      <span class="doppel-typing" aria-hidden="true">
                        <span />
                        <span />
                        <span />
                      </span>
                    </span>
                    <span class="mb-2 min-w-0 truncate text-[12px] text-muted-foreground">
                      {sending() || !busyHere() ? "answering…" : doppelActivityPhrase(busyHere()!)}
                    </span>
                  </li>
                </Show>
              </ol>

              {/* The one-time setup, until it ran: how much doppel does in
                  each stage of the work. Older backends send no levels at
                  all, and then nothing is asked. */}
              <Show when={props.view.settings.lifecycle === null}>
                <section
                  class="mt-8 rounded-2xl border border-border-subtle px-5 py-4"
                  aria-label="How much doppel takes off your hands"
                  data-testid="doppel-setup"
                >
                  <h3 class="text-[15px] font-semibold">What should I take off your hands?</h3>
                  <p class="mb-4 mt-0.5 text-[13px] text-muted-foreground">
                    Your work, from a request to production. Set each stage once; I start from
                    there.
                  </p>
                  <DoppelLifecycleSetup />
                </section>
              </Show>

              {/* What "nothing needs you" covers, and what doppel could not see.
                  Keyed by the project it is about, which seeing it marks. */}
              <Show when={pinned().length === 0 && here()} keyed>
                {(about) => (
                  <div
                    ref={(el) => {
                      // Nothing waits: there is nothing further up to miss, so
                      // showing this is seeing the project.
                      if (!observer) saw(about, {});
                      else {
                        observed.set(el, { slug: about });
                        observer.observe(el);
                      }
                    }}
                    class="mt-4 space-y-0.5 pb-1"
                    data-testid="doppel-empty"
                  >
                    <Show when={paused()}>
                      <Notice testId="doppel-paused">
                        Paused for this project ·{" "}
                        <button type="button" class={LINK} onClick={openDoppelSettings}>
                          resume in settings
                        </button>
                      </Notice>
                    </Show>
                    <Show when={gettingToKnow()}>
                      {(line) => (
                        <div
                          data-testid="doppel-getting-to-know"
                          data-state={doppelHydration(hereView().knowledge).state}
                        >
                          <Notice>{line()}</Notice>
                        </div>
                      )}
                    </Show>
                    <Notice testId="doppel-receipt">{receipt().line}</Notice>
                    <Show when={receipt().blind}>
                      {(line) => <Notice testId="doppel-blind">{line()}</Notice>}
                    </Show>
                  </div>
                )}
              </Show>
            </div>
          </div>

          <Show when={!atEnd()}>
            <button
              type="button"
              class="absolute bottom-3 left-1/2 flex size-8 -translate-x-1/2 items-center justify-center rounded-full border border-border-subtle bg-popover text-muted-foreground shadow-md hover:text-foreground focus-ring"
              aria-label="Go to the newest message"
              data-testid="doppel-to-end"
              onClick={() => toEnd(true)}
            >
              <ChevronDownIcon class="size-4" />
            </button>
          </Show>
        </div>

        <footer class="shrink-0 px-5 pb-4 pt-1">
          <div class="relative mx-auto w-full max-w-[760px]">
            <Show when={hint()}>
              {(text) => (
                <p
                  class="mb-2 flex items-start gap-2 rounded-xl bg-surface-sunken px-3 py-2 text-[13px] leading-snug text-foreground"
                  role="status"
                  data-testid="doppel-hint"
                >
                  <span class="min-w-0 flex-1 break-words">{text()}</span>
                  <button
                    type="button"
                    class="shrink-0 px-0.5 text-muted-foreground hover:text-foreground focus-ring"
                    aria-label="Dismiss"
                    onClick={() => setHint(null)}
                  >
                    ×
                  </button>
                </p>
              )}
            </Show>
            <Show when={mentionMatches().length > 0}>
              <ul
                class="absolute inset-x-0 bottom-full z-10 mb-2 overflow-hidden rounded-xl border border-border-subtle bg-popover py-1 shadow-lg"
                role="listbox"
                aria-label="Projects"
                data-testid="doppel-mentions"
              >
                <For each={mentionMatches()}>
                  {(choice, i) => (
                    <li
                      role="option"
                      aria-selected={i() === mentionIndex() % mentionMatches().length}
                    >
                      <button
                        type="button"
                        class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[13px] hover:bg-hover"
                        classList={{
                          "bg-selected": i() === mentionIndex() % mentionMatches().length,
                        }}
                        // Keep the cursor in the message box.
                        onMouseDown={(e) => e.preventDefault()}
                        onClick={() => pickMention(choice)}
                      >
                        <Show
                          when={"all" in choice ? null : choice}
                          fallback={
                            <>
                              <span class="w-4" />
                              <span class="min-w-0 flex-1 truncate">All projects</span>
                              <span class="font-mono text-[11px] text-muted-foreground">@all</span>
                            </>
                          }
                        >
                          {(project) => (
                            <>
                              <span
                                class="w-4 text-center font-mono font-semibold"
                                style={{ color: project().color }}
                              >
                                {project().sigil}
                              </span>
                              <span class="min-w-0 flex-1 truncate">{project().name}</span>
                              <span class="font-mono text-[11px] text-muted-foreground">
                                @{project().slug}
                              </span>
                            </>
                          )}
                        </Show>
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            <Show when={replying()}>
              {(r) => (
                <p
                  class="mb-1.5 flex items-center gap-1.5 px-2 text-[12px] text-muted-foreground"
                  data-testid="doppel-replying"
                >
                  <span class="min-w-0 flex-1 truncate">
                    Replying to: {firstChars(r().text, 80)}
                  </span>
                  <button
                    type="button"
                    class="shrink-0 px-0.5 text-muted-foreground hover:text-foreground focus-ring"
                    aria-label="Stop replying"
                    onClick={() => setReplying(null)}
                  >
                    ×
                  </button>
                </p>
              )}
            </Show>
            {/* The message box: what is written on top, where it goes and the
                send button on the line under it. */}
            <div class="rounded-[22px] border border-border-subtle bg-surface-raised shadow-sm transition-colors focus-within:border-border-strong">
              <textarea
                ref={(el) => (composer = el)}
                class="block min-h-11 w-full resize-none bg-transparent px-4 pb-1 pt-3 text-[14px] leading-6 text-foreground placeholder:text-muted-foreground focus:outline-none"
                rows={1}
                placeholder={multi() ? "Message doppel… @ names a project" : "Message doppel…"}
                aria-label="Message doppel"
                value={draft()}
                onInput={(e) => {
                  setDraft(e.currentTarget.value);
                  setCaret(e.currentTarget.selectionStart);
                  setMentionClosed(false);
                  setMentionIndex(0);
                }}
                onKeyUp={(e) => setCaret(e.currentTarget.selectionStart)}
                onClick={(e) => setCaret(e.currentTarget.selectionStart)}
                onKeyDown={(e) => {
                  const matches = mentionMatches();
                  if (matches.length > 0 && !e.isComposing) {
                    const move = e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0;
                    if (move !== 0) {
                      e.preventDefault();
                      setMentionIndex((i) => (i + move + matches.length) % matches.length);
                      return;
                    }
                    if (e.key === "Enter" || e.key === "Tab") {
                      e.preventDefault();
                      pickMention(matches[mentionIndex() % matches.length]!);
                      return;
                    }
                    if (e.key === "Escape") {
                      e.preventDefault();
                      e.stopPropagation();
                      setMentionClosed(true);
                      return;
                    }
                  }
                  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
                    e.preventDefault();
                    void send();
                  }
                }}
              />
              <div class="flex items-center gap-2 pb-2 pl-4 pr-2">
                <span
                  class="min-w-0 flex-1 truncate text-[12px] text-muted-foreground"
                  data-testid="doppel-to"
                >
                  {toLine()}
                </span>
                <button
                  type="button"
                  class="flex size-8 shrink-0 items-center justify-center rounded-full bg-primary text-primary-foreground transition-opacity focus-ring disabled:opacity-30"
                  aria-label="Send"
                  data-testid="doppel-send"
                  disabled={sending() || draft().trim() === ""}
                  onClick={() => void send()}
                >
                  <SendGlyph />
                </button>
              </div>
            </div>
            {/* What doppel used, once for every project, a click away from where
                its budget is set. */}
            <Show when={meter()}>
              {(m) => (
                <button
                  type="button"
                  class="mt-2 flex w-full items-center gap-2 rounded-md px-2 py-0.5 text-left text-[11.5px] text-muted-foreground hover:text-foreground focus-ring"
                  title={m().detail}
                  data-testid="doppel-meter"
                  onClick={openDoppelSettings}
                >
                  <Show when={m().bar}>
                    {(bar) => (
                      <span
                        class="relative h-1 w-16 shrink-0 overflow-hidden rounded-full bg-selected"
                        data-testid="doppel-usage-meter"
                        data-level={bar().level}
                        aria-hidden="true"
                      >
                        <Show when={bar().window != null}>
                          <span
                            class="absolute inset-y-0 left-0 bg-foreground-dim"
                            data-testid="doppel-usage-window"
                            style={{ width: `${bar().window}%` }}
                          />
                        </Show>
                        <span
                          class={`absolute inset-y-0 left-0 rounded-full ${USAGE_FILL[bar().level]}`}
                          data-testid="doppel-usage-fill"
                          style={{
                            width: `${bar().percent}%`,
                            // A sliver still shows that doppel used some.
                            "min-width": bar().percent > 0 ? "2px" : undefined,
                          }}
                        />
                        <Show when={bar().ceiling != null}>
                          <span
                            class="absolute inset-y-0 w-px bg-foreground-subtle"
                            data-testid="doppel-usage-ceiling"
                            style={{ left: `${bar().ceiling}%` }}
                          />
                        </Show>
                      </span>
                    )}
                  </Show>
                  <span class="min-w-0 flex-1 truncate tabular-nums" data-testid="doppel-usage">
                    {m().text}
                  </span>
                </button>
              )}
            </Show>
          </div>
        </footer>
      </div>

      {/* doppel itself, in the sidebar: large and alive, what waits for you,
          whom it speaks for, and what it does. The portal's own box takes no
          room, so the panel fills the sidebar's column. */}
      <Show when={doppelRailHost()}>
        {(host) => (
          <Portal
            mount={host()}
            ref={(box: HTMLDivElement) => {
              box.style.display = "contents";
            }}
          >
            <aside
              class="doppel-rail flex min-h-0 flex-1 flex-col overflow-y-auto"
              aria-label="About doppel"
              data-testid="doppel-rail"
            >
              <div class="relative flex flex-col items-center px-6 pb-6 pt-9 text-center">
                <SettingsButton class="absolute right-3 top-3" />
                <div
                  class="max-w-full text-foreground transition-opacity duration-300"
                  classList={{ "opacity-60": presence() === "paused" }}
                  data-testid="doppel-face"
                  data-presence={presence()}
                  aria-hidden="true"
                >
                  <DoppelFigure
                    class="w-[176px] max-w-full"
                    stage
                    depth={4}
                    mood={faceMood()}
                    reacts
                  />
                </div>
                <p class="mt-3 flex items-center gap-2">
                  <span class="text-[26px] font-semibold leading-none tracking-[-0.02em] text-foreground">
                    doppel
                  </span>
                  <DoppelPreviewTag />
                </p>
                <p
                  class="mt-2 flex min-w-0 max-w-full items-center justify-center gap-1.5 text-[13px] text-muted-foreground"
                  aria-live="polite"
                >
                  <span class="min-w-0 truncate" data-testid="doppel-status">
                    {statusLine()}
                  </span>
                  <Elapsed />
                </p>
              </div>

              <section class="border-t border-border-subtle px-5 py-4" data-testid="doppel-needs">
                <h3 class="flex items-center gap-2 text-[12.5px] font-medium text-muted-foreground">
                  Needs you
                  <Show when={pinned().length > 0}>
                    <span class="rounded-md bg-selected px-1.5 py-px text-[11px] tabular-nums text-foreground">
                      {pinned().length}
                    </span>
                  </Show>
                </h3>
                <Show
                  when={pinned().length > 0}
                  fallback={
                    <p class="mt-1.5 text-[13px] text-foreground-subtle">Nothing right now.</p>
                  }
                >
                  <ul class="-mx-2 mt-1.5 space-y-px">
                    <For each={pinned()}>
                      {(r) => (
                        <li>
                          <button
                            type="button"
                            class="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] leading-snug text-foreground hover:bg-hover focus-ring"
                            data-testid="doppel-needs-item"
                            onClick={() => showRow(r.key)}
                          >
                            <span
                              class="mt-px w-4 shrink-0 text-center font-mono font-semibold"
                              style={{ color: sourceOf(r.slug)?.project.color }}
                              aria-hidden="true"
                            >
                              {sourceOf(r.slug)?.project.sigil}
                            </span>
                            <span class="line-clamp-2 min-w-0 flex-1">{pinTitle(r)}</span>
                          </button>
                        </li>
                      )}
                    </For>
                  </ul>
                </Show>
              </section>

              {/* What doppel is doing for you right now, a click bringing it
                  into view. Nothing here while it is quiet. */}
              <Show when={working().length > 0}>
                <section
                  class="border-t border-border-subtle px-5 py-4"
                  data-testid="doppel-working-on"
                >
                  <h3 class="text-[12.5px] font-medium text-muted-foreground">Working on</h3>
                  <ul class="-mx-2 mt-1.5 space-y-px">
                    <For each={working()}>
                      {(r) => (
                        <li>
                          <button
                            type="button"
                            class="flex w-full items-start gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] leading-snug text-foreground hover:bg-hover focus-ring"
                            data-testid="doppel-working-item"
                            onClick={() => showRow(r.key)}
                          >
                            <span
                              class="mt-px w-4 shrink-0 text-center font-mono font-semibold"
                              style={{ color: sourceOf(r.slug)?.project.color }}
                              aria-hidden="true"
                            >
                              {sourceOf(r.slug)?.project.sigil}
                            </span>
                            <span class="line-clamp-2 min-w-0 flex-1">{pinTitle(r)}</span>
                          </button>
                        </li>
                      )}
                    </For>
                  </ul>
                </section>
              </Show>

              {/* The projects doppel speaks for. With more than one, a click
                  shows that project alone, and again (or All projects) every
                  project. */}
              <section
                class="border-t border-border-subtle px-5 py-4"
                data-testid="doppel-projects"
              >
                <h3 class="text-[12.5px] font-medium text-muted-foreground">Projects</h3>
                <ul class="-mx-2 mt-1.5 space-y-px">
                  <Show when={multi()}>
                    <li>
                      <button
                        type="button"
                        class="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px] text-foreground hover:bg-hover focus-ring"
                        classList={{ "bg-selected": narrowed() === null }}
                        aria-pressed={narrowed() === null}
                        data-testid="doppel-project-all"
                        onClick={() => showProject(null)}
                      >
                        <span class="w-4 shrink-0" aria-hidden="true" />
                        All projects
                      </button>
                    </li>
                  </Show>
                  <For each={sources()}>
                    {(src) => (
                      <li>
                        <Dynamic
                          component={multi() ? "button" : "div"}
                          type={multi() ? "button" : undefined}
                          class="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[13px]"
                          classList={{
                            "hover:bg-hover focus-ring": multi(),
                            "bg-selected": narrowed() === src.project.slug,
                          }}
                          aria-pressed={multi() ? narrowed() === src.project.slug : undefined}
                          title={multi() ? `Show only ${src.project.name}` : undefined}
                          data-testid="doppel-project"
                          data-project={src.project.slug}
                          onClick={
                            multi()
                              ? () =>
                                  showProject(
                                    narrowed() === src.project.slug ? null : src.project.slug,
                                  )
                              : undefined
                          }
                        >
                          <Sigil project={src.project} />
                          <span class="min-w-0 truncate text-foreground">{src.project.name}</span>
                          <span class="ml-auto min-w-0 shrink truncate pl-2 text-[12px] text-muted-foreground">
                            {doppelStatusLine(src.view)}
                          </span>
                        </Dynamic>
                      </li>
                    )}
                  </For>
                </ul>
              </section>

              <section
                class="border-t border-border-subtle px-5 py-4"
                data-testid="doppel-abilities"
              >
                <h3 class="text-[12.5px] font-medium text-muted-foreground">What doppel does</h3>
                <dl class="mt-2.5 space-y-3">
                  <For each={DOPPEL_ABILITIES}>
                    {(a) => (
                      <div>
                        <dt class="text-[13px] font-medium text-foreground">{a.what}</dt>
                        <dd class="mt-0.5 text-[12.5px] leading-relaxed text-foreground-subtle">
                          {a.how}
                        </dd>
                      </div>
                    )}
                  </For>
                </dl>
              </section>
            </aside>
          </Portal>
        )}
      </Show>
    </div>
  );
};

export default DoppelChat;
