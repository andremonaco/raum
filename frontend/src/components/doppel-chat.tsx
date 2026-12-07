/**
 * doppel's chat: the whole of it, opened from the face in the top row, the
 * `open-doppel` shortcut or a toast. One conversation, the way a messenger
 * shows one: you write on the right, doppel on the left.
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
 * project you name with `@`, else to the active one.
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
import { Dynamic } from "solid-js/web";
import { openUrl } from "@tauri-apps/plugin-opener";

import type { ProjectListItem } from "../stores/projectStore";
import { kindDisplayLabel } from "../lib/agentKind";
import {
  DOPPEL_KIND_LABEL,
  type DoppelAction,
  type DoppelBriefing,
  type DoppelEntry,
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
  doppelFooter,
  doppelGettingToKnow,
  doppelHydration,
  doppelInline,
  doppelIntroRead,
  doppelLaunchPrompt,
  doppelMood,
  doppelPrStatus,
  doppelPresence,
  doppelReceipt,
  doppelRecommendation,
  doppelSkipLabel,
  doppelStage,
  doppelStatusLine,
  doppelTempoLabel,
  doppelTimeline,
  doppelUsage,
  doppelUsageMeter,
  DOPPEL_ACTION_COST,
  DOPPEL_ACTION_LABEL,
  doppelActionNote,
  doppelActionTitle,
  DOPPEL_CAPABILITY_LABEL,
  type DoppelCapability,
  type DoppelPermissionOffer,
  type DoppelSituationQuestion,
  doppelSituationAnswer,
  type DoppelRecipeQuestion,
  doppelRecipeAnswer,
  type DoppelConventionQuestion,
  answerDoppelConvention,
  type DoppelTextApproval,
  answerDoppelTextApproval,
  type DoppelCitedView,
  keepDoppelLesson,
  undoDoppelUserLine,
  forgetDoppelLesson,
  doppelLessonEvidence,
  setDoppelPermission,
  loadDoppelFixPrompt,
  copyDoppelFixBrief,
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
  setDoppelDraft,
  setDoppelSourceConsent,
  showDoppelSession,
  snoozeDoppelItem,
} from "../lib/doppel";
import { writePendingText } from "../lib/sessionReference";
import { openSettingsSection } from "../lib/settingsNav";
import { DoppelFigure } from "./doppel-figure";
import { DoppelSamples, type DoppelSamplesShown } from "./doppel-samples";
import {
  DOPPEL_SECTION_LABEL as SECTION_LABEL,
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
import "./doppel-chat.css";

/** Messages from the same side this close together read as one run. */
const RUN_MS = 5 * 60_000;
/** How far from the end still counts as reading the newest message. */
const NEAR_END_PX = 64;
/** This close to the top, the previous page of the conversation loads. */
const NEAR_TOP_PX = 40;
/** Messages a page holds. */
const PAGE = 40;

/** The usage bar's fill, in the tones of the sidebar's usage meters. */
const USAGE_FILL: Record<DoppelUsageMeter["level"], string> = {
  ok: "bg-foreground-subtle",
  warn: "bg-warning",
  over: "bg-destructive",
};

const ICON_BUTTON =
  "flex size-7 shrink-0 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-hover hover:text-foreground focus-ring";
const LINK = "underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring";
const CODE_BLOCK =
  "max-h-36 overflow-auto whitespace-pre-wrap break-words rounded-lg bg-surface-sunken px-2 py-1.5 font-mono text-[11px] leading-snug";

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

function openDoppelSettings(): void {
  closeDoppelInbox();
  openSettingsSection("doppel");
}

// A name may hold dots and dashes, but does not end in one: "@my-app." at
// the end of a sentence names `my-app`.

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
 *  things only this opening of the chat has (the briefing, the return
 *  brief, the one-time note on what doppel costs). */
type Row = { tail: boolean; head: boolean; day: string | null } & (
  | DoppelEntry
  | { kind: "briefing"; key: string; atMs: number; slug: string; briefing: DoppelBriefing }
  | { kind: "brief"; key: string; atMs: number; slug: string; text: string }
  | { kind: "intro"; key: string; atMs: number; slug: string }
);

type RowSeed = Row extends infer R
  ? R extends Row
    ? Omit<R, "tail" | "head" | "day">
    : never
  : never;

const sideOf = (row: RowSeed): "user" | "doppel" | "event" =>
  row.kind === "briefing" || row.kind === "brief" || row.kind === "intro"
    ? "doppel"
    : doppelEntrySide(row);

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
  <div classList={{ "pr-4": p.side === "doppel", "pl-12": p.side === "user" }}>
    <div class="flex items-end gap-1.5" classList={{ "flex-row-reverse": p.side === "user" }}>
      <Show when={p.side === "doppel"}>
        <span class="mb-0.5 flex size-5 shrink-0 items-center justify-center text-foreground">
          <Show when={p.tail}>
            <DoppelFigure class="size-5" mood="idle" still />
          </Show>
        </span>
      </Show>
      <div
        class="doppel-bubble min-w-0"
        classList={{ "flex-1": p.wide }}
        data-side={p.side}
        data-tail={p.tail ? "" : undefined}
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
      <div class="mt-1.5 flex flex-wrap gap-1.5 pl-[26px]" data-testid="doppel-choices">
        {p.choices}
      </div>
    </Show>
    <Show when={p.note}>
      <p class="mt-1 pl-[26px] text-[11px] text-muted-foreground" data-testid="doppel-outcome">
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

/** A card's ways to close it. The last stays until a reply can close a
 *  card as wrong (`CARD_VERDICTS`, after the owner's G4 run); it goes in
 *  the same change that switches that on. */
const CARD_CLOSE_ACTIONS = [
  { label: "Mark done", what: "mark it done", reason: "already_done" },
  { label: "Remind me tomorrow", what: "snooze it", reason: null },
  { label: "Dismiss", what: "dismiss it", reason: "not_wanted" },
  { label: "Dismiss — it's wrong", what: "dismiss it", reason: "wrong" }, // until G4
] as const satisfies readonly {
  label: string;
  what: string;
  reason: DoppelDismissReason | null;
}[];

/** A card doppel raised: what it found and why, and under the bubble what
 *  can be done about it. */
const CardBubble: Component<{
  item: DoppelItem;
  view: DoppelView;
  project: ProjectListItem;
  tail: boolean;
  now: number;
  onHint: (hint: string | null) => void;
  /** Answer the card in the chat. */
  onReply?: () => void;
}> = (p) => {
  const [open, setOpen] = createSignal(false);
  const [why, setWhy] = createSignal(false);
  const [pending, setPending] = createSignal<"start" | "fix" | null>(null);
  const slug = () => p.project.slug;
  const investigating = () => p.view.researching.includes(p.item.id);
  const actions = createMemo(() => doppelActions(p.item, p.view));
  const live = () => p.item.status === "open";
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

  return (
    <Bubble
      side="doppel"
      tail={p.tail}
      wide
      menuLabel={`Actions for: ${p.item.title}`}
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
          <Show when={!live()}>
            <DropdownMenuItem
              class="text-[13px]"
              onSelect={() => change("put it back", restoreDoppelItem(slug(), p.item.id))}
            >
              Put back as open
            </DropdownMenuItem>
            <DropdownMenuSeparator />
          </Show>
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
        </div>
      )}
    >
      <p class={`flex items-center gap-1 ${SECTION_LABEL}`}>
        <Show when={p.item.kind === "risk" && live()}>
          <TriangleAlertIcon class="size-3 shrink-0 text-warning" />
        </Show>
        <span class="min-w-0 truncate">
          {doppelStage(p.item)} · {DOPPEL_KIND_LABEL[p.item.kind]}
          <Show when={p.item.research}> · investigated</Show>
        </span>
      </p>
      <p class="mt-0.5 font-medium">{p.item.title}</p>
      <p class="mt-0.5 text-muted-foreground" classList={{ "line-clamp-3": !open() }}>
        {p.item.why}
      </p>

      <Show when={working()}>
        {(line) => (
          <p class="mt-1.5 flex items-center gap-1.5 text-[12px]" data-testid="doppel-working">
            <Show
              when={p.item.status !== "landed"}
              fallback={<CheckIcon class="size-3 shrink-0 text-muted-foreground" />}
            >
              <LoaderIcon
                class="size-3 shrink-0 motion-safe:animate-spin"
                classList={{ "text-success": p.item.status === "claimed" }}
              />
            </Show>
            <span class="min-w-0">
              {line()}
              <Show when={p.item.fixBranch}>
                {(branch) => (
                  <span
                    class="font-mono text-[11px] text-muted-foreground"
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
      <Show when={p.item.pr}>
        {(pr) => (
          <p class="mt-1.5 text-[12px] text-muted-foreground" data-testid="doppel-pr">
            <button
              type="button"
              class={LINK}
              title={`Open ${pr().url}`}
              onClick={() => void openUrl(pr().url).catch(() => undefined)}
            >
              PR #{pr().number}
            </button>
            {" · "}
            <span
              classList={{ "text-destructive": pr().state === "open" && pr().checks === "red" }}
            >
              {doppelPrStatus(pr())}
            </span>
          </p>
        )}
      </Show>

      {/* A fix that could not start is said in the conversation; the card
          keeps a short reminder until the next attempt. */}
      <Show when={live() && p.item.fixFailedAtMs}>
        {(at) => (
          <p class="mt-1.5 text-[12px] text-muted-foreground" data-testid="doppel-fix-failed">
            The last fix could not start (
            {doppelAge(at(), p.now) === "now" ? "just now" : `${doppelAge(at(), p.now)} ago`}); see
            above for why.
          </p>
        )}
      </Show>

      <Show when={why() && p.item.because}>
        {(because) => (
          <p class="mt-1.5 text-[12px] text-muted-foreground" data-testid="doppel-why">
            Picked on its own: {because().replace(/[.\s]+$/, "")}.
          </p>
        )}
      </Show>

      <Show when={live() && doppelRecommendation(p.item, p.view)}>
        {(line) => (
          <p class="mt-1.5 text-[12px] text-muted-foreground" data-testid="doppel-recommends">
            {line()}
          </p>
        )}
      </Show>

      <Show when={open()}>
        <div
          class="mt-2 space-y-1.5 text-[12px] text-muted-foreground"
          data-testid="doppel-details"
        >
          <Show when={p.item.note}>{(note) => <p>{note()}</p>}</Show>
          <Show when={p.item.evidence.length > 0}>
            <ul class="space-y-1">
              <For each={p.item.evidence}>
                {(e) => (
                  <li class="break-words rounded-lg bg-surface-sunken px-2 py-1 font-mono text-[11px]">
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
                class="whitespace-pre-wrap rounded-lg bg-surface-sunken px-2 py-1.5"
                data-testid="doppel-research"
              >
                {report()}
              </p>
            )}
          </Show>
          {/* The exact text an agent is started with, so the user approves
              the instruction and not just a title. */}
          <Show when={offers()}>
            <div data-testid="doppel-prompt">
              <button
                type="button"
                class="flex items-center gap-1 hover:text-foreground focus-ring"
                aria-expanded={promptOpen()}
                onClick={togglePrompt}
              >
                <Dynamic
                  component={promptOpen() ? ChevronDownIcon : ChevronRightIcon}
                  class="size-3 shrink-0"
                />
                What the agent will be told
              </button>
              <Show when={promptOpen()}>
                <p class="mt-1 text-[11px]">
                  {fixOffered()
                    ? "When you choose Fix in a worktree:"
                    : "When you start a session here:"}
                </p>
                <Show
                  when={fixOffered()}
                  fallback={<pre class={`mt-1 ${CODE_BLOCK}`}>{doppelLaunchPrompt(p.item)}</pre>}
                >
                  <Show
                    when={fixPrompt()}
                    keyed
                    fallback={<p class="mt-1 text-[11px]">Loading…</p>}
                  >
                    {(got) =>
                      "text" in got ? (
                        <pre class={`mt-1 ${CODE_BLOCK}`}>{got.text}</pre>
                      ) : (
                        <p class="mt-1 text-[11px]" data-testid="doppel-prompt-error">
                          Could not load it: {got.error}
                        </p>
                      )
                    }
                  </Show>
                </Show>
              </Show>
            </div>
          </Show>
        </div>
      </Show>

      <button
        type="button"
        class="mt-1.5 text-[12px] text-muted-foreground hover:text-foreground focus-ring"
        aria-expanded={open()}
        aria-label={`${open() ? "Hide" : "Show"} details of: ${p.item.title}`}
        onClick={() => setOpen((v) => !v)}
      >
        {open() ? "Less" : "Details"}
      </button>
    </Bubble>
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
 * Release steps doppel saw once (plan 25 §3.18): Allow checks the next
 * release against them, Not this one declines them. Only this click
 * approves them.
 */
const RecipeQuestionBubble: Component<{
  question: DoppelRecipeQuestion;
  view: DoppelView;
  tail: boolean;
  projects: readonly ProjectListItem[];
  onHint: (hint: string | null) => void;
}> = (p) => {
  const answer = (allow: boolean) =>
    doppelTry(
      doppelRecipeAnswer(p.view.projectSlug, p.question.id, allow),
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
            aria-label={`Allow: ${p.question.text}`}
            onClick={() => answer(true)}
          >
            Allow
          </button>
          <button
            type="button"
            class="doppel-chip focus-ring"
            aria-label={`Not this one: ${p.question.text}`}
            onClick={() => answer(false)}
          >
            Not this one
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

/**
 * A line the developer keeps telling their agents, which doppel asks to
 * write down in the project's instruction file (plan 70 §3.1). Allow is the
 * only way it is written; Not this one declines it for good. The ⋯ menu
 * shows what they typed that it rests on.
 */
const ConventionBubble: Component<{
  question: DoppelConventionQuestion;
  view: DoppelView;
  tail: boolean;
  projects: readonly ProjectListItem[];
  now: number;
  onHint: (hint: string | null) => void;
}> = (p) => {
  const [typed, setTyped] = createSignal(false);
  const [pending, setPending] = createSignal(false);
  const answer = (allow: boolean) => {
    setPending(true);
    void answerDoppelConvention(p.view.projectSlug, p.question.id, allow)
      .then((said) => p.onHint(said))
      .catch((e: unknown) => p.onHint(`Could not record your answer: ${doppelReason(e)}`))
      .finally(() => setPending(false));
  };
  return (
    <Bubble
      side="doppel"
      tail={p.tail}
      wide
      menuLabel={`Actions for: ${p.question.text}`}
      menu={() => (
        <DropdownMenuItem class="text-[13px]" onSelect={() => setTyped((v) => !v)}>
          {typed() ? "Hide what you typed" : "Show what you typed"}
        </DropdownMenuItem>
      )}
      choices={
        <Choices
          what={p.question.text}
          disabled={pending()}
          choices={[
            { label: "Allow", run: () => answer(true) },
            { label: "Not this one", run: () => answer(false) },
          ]}
        />
      }
    >
      <p class="whitespace-pre-wrap break-words">
        <Inline text={p.question.text} projects={p.projects} />
      </p>
      <Show when={typed()}>
        <ul class="mt-1.5 space-y-1 text-[12px] text-muted-foreground" data-testid="doppel-typed">
          <For each={p.question.cited}>
            {(c) => (
              <li class="break-words">
                {[
                  c.atMs > 0 ? doppelDay(c.atMs, p.now) : null,
                  c.harness
                    ? kindDisplayLabel(c.harness)
                    : c.kind === "message"
                      ? "to doppel"
                      : null,
                ]
                  .filter(Boolean)
                  .join(", ")}
                {c.atMs > 0 || c.harness ? ": " : ""}
                {c.text}
              </li>
            )}
          </For>
        </ul>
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
  fix: "A fix runs as a visible session in a new worktree and opens a pull request; it never touches your checkout and never merges.",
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
        fallback={<pre class={`mt-1.5 ${CODE_BLOCK}`}>{s().command}</pre>}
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

/** A line the conversation says about itself, centred between the bubbles. */
const Notice: Component<{ children: JSX.Element; testId?: string; role?: "status" }> = (p) => (
  <p
    class="mx-auto max-w-[85%] text-center text-[11px] leading-snug text-muted-foreground"
    role={p.role}
    data-testid={p.testId}
  >
    {p.children}
  </p>
);

/** The chat. `view` is the active project's; `others` are the remaining
 *  projects doppel watches. Exported for tests; mounted inside the popover. */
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
  /** More than one project talks here, so each message says whose it is. */
  const multi = () => sources().length > 1;
  const sourceOf = (s: string) => sources().find((src) => src.view.projectSlug === s);
  const tag = (s: string) => (multi() ? sourceOf(s)?.project.name : undefined);
  /** What doppel is doing right now, the active project's work first. */
  const busyAt = createMemo(() => {
    for (const src of sources()) {
      const activity = doppelActivity(src.view);
      if (activity) return { activity, project: src.project };
    }
    return null;
  });
  const busy = () => busyAt()?.activity ?? null;
  const gettingToKnow = createMemo(() => doppelGettingToKnow(v()));
  const receipt = createMemo(() => {
    const names = new Map(sources().map((s) => [s.view.projectSlug, s.project.name]));
    return doppelReceipt(
      sources().map((s) => s.view),
      now(),
      (slug) => names.get(slug) ?? slug,
    );
  });

  // A brief is about the time before this visit, and marking the project
  // seen ends it; so each project's is taken once, the first time it is
  // shown, and kept for as long as the chat is open.
  const briefs = new Map<string, string | null>();
  const briefOf = (view: DoppelView): string | null => {
    if (!briefs.has(view.projectSlug)) briefs.set(view.projectSlug, view.brief);
    return briefs.get(view.projectSlug) ?? null;
  };

  const rows = createMemo<Row[]>(() => {
    const seeds: RowSeed[] = [
      ...doppelTimeline(
        sources().map((s) => s.view),
        older(),
      ),
    ];
    // The briefing and the return brief belong to when the user came back;
    // the note on cost is the newest thing until it was read.
    const extras: RowSeed[] = [];
    const b = doppelBriefing();
    if (b) {
      extras.push({
        kind: "briefing",
        key: "briefing",
        atMs: b.untilMs,
        slug: slug(),
        briefing: b,
      });
    }
    for (const src of sources()) {
      const text = briefOf(src.view);
      if (text) {
        const s = src.view.projectSlug;
        extras.push({ kind: "brief", key: `${s}:brief`, atMs: openedAt, slug: s, text });
      }
    }
    if (introShown) {
      extras.push({ kind: "intro", key: "intro", atMs: openedAt, slug: slug() });
    }
    // Questions that block (atMs at the far end) stay last.
    const merged = [...seeds, ...extras].sort((a, b2) => a.atMs - b2.atMs);
    const today = now();
    return merged.map((row, i) => {
      const prev = merged[i - 1];
      const next = merged[i + 1];
      const at = Math.min(row.atMs, today);
      const day = doppelDay(at, today);
      const joins = (a: RowSeed, b2: RowSeed) =>
        sideOf(a) === sideOf(b2) &&
        a.slug === b2.slug &&
        Math.abs(Math.min(b2.atMs, today) - Math.min(a.atMs, today)) < RUN_MS;
      return {
        ...row,
        head: !prev || !joins(prev, row),
        tail: !next || !joins(row, next),
        day: !prev || doppelDay(Math.min(prev.atMs, today), today) !== day ? day : null,
      } as Row;
    });
  });

  const viewOf = (s: string) =>
    s === slug() ? v() : props.others?.find((o) => o.view.projectSlug === s)?.view;
  /** The live duty a message is about while it waits for the user. */
  const owedDuty = (r: Row): DoppelDuty | undefined => {
    if (r.kind !== "message") return undefined;
    const duty = doppelMessageDuty(r.message, viewOf(r.slug)?.duties);
    return duty?.nextActor === "developer" ? duty : undefined;
  };
  /** What still waits for the user, oldest first: pinned above the chat. */
  const pinned = createMemo(() =>
    rows().filter(
      (r) =>
        (r.kind === "card" && r.item.status === "open") ||
        r.kind === "checks" ||
        r.kind === "consent" ||
        r.kind === "offer" ||
        r.kind === "situation_question" ||
        r.kind === "recipe_question" ||
        r.kind === "convention" ||
        r.kind === "text_approval" ||
        owedDuty(r) !== undefined,
    ),
  );
  const pinTitle = (r: Row): string =>
    r.kind === "card"
      ? r.item.title
      : r.kind === "message"
        ? (owedDuty(r)?.title ?? "")
        : r.kind === "checks"
          ? doppelChecksAsk(r.question)
          : r.kind === "consent"
            ? `The repository asks to run “${r.source.label}”`
            : r.kind === "offer"
              ? `May I ${DOPPEL_CAPABILITY_LABEL[r.offer.capability].replace(" it proposes", " I propose")} on my own?`
              : r.kind === "situation_question" ||
                  r.kind === "recipe_question" ||
                  r.kind === "convention"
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
      if (above.kind === "card" && above.item.id === answered.itemId) return null;
    }
    return firstChars(answered.text, 60);
  };
  // ── What was seen ────────────────────────────────────────────────────
  // Opening the chat is not reading it. A project counts as seen once its
  // content was on screen: one of its cards or questions, or (when it has
  // none) one of its messages. A card further up than the reader scrolled,
  // or another project's card the "all projects" switch has not revealed,
  // was not seen. Without IntersectionObserver (tests, old webviews)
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
      const hasCards = pinned().some((r) => r.slug === s);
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
      case "card":
        return row.item.status === "open" ? { card: true, id: row.item.id } : {};
      case "checks":
      case "consent":
      case "offer":
      case "situation_question":
      case "recipe_question":
      case "convention":
      case "text_approval":
        return { card: true };
      case "message":
        return owedDuty(row) ? { card: true } : {};
      case "brief":
        return {};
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
  /** Every project's conversation is shown from its first message. */
  const atStart = () =>
    sources().every((src) => {
      const s = src.view.projectSlug;
      return startOf()[s] === true || oldestSeq(s) === 0;
    });
  let loadingOlder = false;
  /** The page before what is shown, for each project that has more; the
   *  reader stays where they were. */
  const loadOlder = async () => {
    if (loadingOlder) return;
    const due = sources()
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
  /** What a weekly message's lessons rest on, open under it. */
  const [basedOn, setBasedOn] = createSignal<{
    slug: string;
    seq: number;
    rows: DoppelCitedView[] | null;
  } | null>(null);
  const runAction = (s: string, m: DoppelMessage, action: DoppelMessageAction) => {
    switch (action.id) {
      case "keep_lesson":
      case "forget_lesson": {
        const id = m.lessonIds?.[action.index ?? -1];
        if (!id) return;
        const keep = action.id === "keep_lesson";
        doppelTry(
          keep ? keepDoppelLesson(s, id) : forgetDoppelLesson(s, id),
          keep ? "keep it" : "forget it",
          setHint,
        );
        return;
      }
      case "show_evidence": {
        const ids = m.lessonIds ?? [];
        setBasedOn({ slug: s, seq: m.seq, rows: null });
        void Promise.all(ids.map((id) => doppelLessonEvidence(s, id).catch(() => []))).then(
          (lists) =>
            setBasedOn((cur) =>
              cur?.slug === s && cur.seq === m.seq ? { ...cur, rows: lists.flat() } : cur,
            ),
        );
        return;
      }
      case "undo_line": {
        const line = action.userLine;
        if (!line) return;
        void undoDoppelUserLine(s, line.id)
          .then(setHint)
          .catch((e: unknown) => setHint(`Could not take it out: ${doppelReason(e)}`));
        return;
      }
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
      case "copy_fix_brief": {
        const id = m.itemId;
        if (!id) return;
        void copyDoppelFixBrief(s, id).then((error) => setHint(error ?? "Copied the fix brief."));
        return;
      }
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
      () => [rows().length, outgoing(), sending(), busy()?.kind] as const,
      () => {
        if (atEnd()) queueMicrotask(() => toEnd());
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
    doppelDestination({ text, reply: replying(), active: slug(), projects: projects() });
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
      const name = to === slug() ? "" : `${sourceOf(to)?.project.name ?? to}: `;
      setHint(`${name}${doppelSkipLabel(skip)}`);
    }
  };

  const statusLine = () => {
    const at = busyAt();
    if (at) return `${multi() ? `${at.project.name} · ` : ""}${doppelActivityPhrase(at.activity)}`;
    return multi() ? `watching ${sources().length} projects` : doppelStatusLine(v());
  };
  const paused = () => v().paused || v().projectConfig?.paused === true;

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
          {/* Whose message it is, once per run: one chat speaks for every project. */}
          <Show when={row().head && multi() && sideOf(row()) !== "event" && src()}>
            {(s) => (
              <p
                class="mb-1 flex items-center gap-1 text-[11px] font-medium text-foreground-subtle"
                classList={{
                  "justify-end": sideOf(row()) === "user",
                  "pl-[26px]": sideOf(row()) !== "user",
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
                    lessons: viewOf(row().slug)?.lessons,
                    userLines: viewOf(row().slug)?.userLines,
                  }),
                );
                const menu = () =>
                  actions().length > 0
                    ? () => (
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
                // A reviewed commit waiting for the user's Allow before raum pushes it.
                const publish = () => {
                  const duty = doppelMessageDuty(m(), viewOf(row().slug)?.duties);
                  return doppelPublishQuestion(duty) ? duty : undefined;
                };
                const outcomes = () =>
                  r().effects.flatMap((e) =>
                    e.state !== "awaiting" && e.outcome ? [e.outcome] : [],
                  );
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
                        <Notice>
                          <Show when={tag(row().slug)}>{(name) => <>{name()} · </>}</Show>
                          <Inline text={m().text} projects={projects()} />
                        </Notice>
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
                        <Show
                          when={(() => {
                            const shown = basedOn();
                            return shown?.slug === row().slug && shown.seq === m().seq
                              ? shown
                              : undefined;
                          })()}
                        >
                          {(shown) => (
                            <ul
                              class="mt-1.5 space-y-1 text-[12px] text-muted-foreground"
                              data-testid="doppel-based-on"
                            >
                              <Show when={shown().rows === null}>
                                <li>Loading…</li>
                              </Show>
                              <For each={shown().rows ?? []}>
                                {(c) => (
                                  <li class="break-words">
                                    {[
                                      c.atMs > 0 ? doppelDay(c.atMs, now()) : null,
                                      c.harness
                                        ? kindDisplayLabel(c.harness)
                                        : c.kind === "message"
                                          ? "to doppel"
                                          : c.kind === "click"
                                            ? "your click"
                                            : null,
                                    ]
                                      .filter(Boolean)
                                      .join(", ")}
                                    {c.atMs > 0 || c.harness ? ": " : ""}
                                    {c.text}
                                  </li>
                                )}
                              </For>
                            </ul>
                          )}
                        </Show>
                      </Bubble>
                      {examplesPopover()}
                    </div>
                  </Show>
                );
              }}
            </Match>
            <Match when={as("card")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-item" data-status={r().item.status}>
                      <CardBubble
                        item={r().item}
                        view={s().view}
                        project={s().project}
                        tail={row().tail}
                        now={now()}
                        onHint={setHint}
                        onReply={cardReply(row().slug, s().view, r().item)}
                      />
                    </div>
                  )}
                </Show>
              )}
            </Match>
            <Match when={as("closed")}>
              {(r) => (
                <div
                  class="flex items-baseline justify-center gap-1.5"
                  data-testid="doppel-closed-item"
                  data-status={r().item.status}
                >
                  <p
                    class="min-w-0 truncate text-[11px] text-muted-foreground"
                    title={r().item.title}
                  >
                    <Show when={r().item.status === "done"}>
                      <CheckIcon class="mr-1 inline size-3 align-[-2px] text-success" />
                    </Show>
                    <Show when={tag(row().slug)}>{(name) => <>{name()} · </>}</Show>
                    {doppelClosedLabel(r().item)} · {r().item.title}
                  </p>
                  {/* A fix whose pull request is still open is not over yet. */}
                  <Show when={r().item.pr?.state === "open" && r().item.pr}>
                    {(pr) => (
                      <button
                        type="button"
                        class={`shrink-0 text-[11px] text-muted-foreground ${LINK}`}
                        title={`Open ${pr().url}`}
                        data-testid="doppel-pr"
                        onClick={() => void openUrl(pr().url).catch(() => undefined)}
                      >
                        PR #{pr().number} · {doppelPrStatus(pr())}
                      </button>
                    )}
                  </Show>
                  <button
                    type="button"
                    class={`shrink-0 text-[11px] text-muted-foreground ${LINK}`}
                    aria-label={`Restore: ${r().item.title}`}
                    onClick={() =>
                      doppelTry(restoreDoppelItem(row().slug, r().item.id), "restore it", setHint)
                    }
                  >
                    restore
                  </button>
                </div>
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
            <Match when={as("recipe_question")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-recipe-question" data-recipe={r().question.id}>
                      <RecipeQuestionBubble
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
            <Match when={as("convention")}>
              {(r) => (
                <Show when={src()}>
                  {(s) => (
                    <div data-testid="doppel-convention" data-convention={r().question.id}>
                      <ConventionBubble
                        question={r().question}
                        view={s().view}
                        tail={row().tail}
                        projects={projects()}
                        now={now()}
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
            <Match when={as("brief")}>
              {(r) => (
                <div data-testid="doppel-brief">
                  <Bubble side="doppel" tail={row().tail}>
                    {r().text}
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
                    up your dependencies, and I write here when something needs you. Anything that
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
              row().tail &&
              row().kind !== "closed" &&
              row().atMs <= now() &&
              sideOf(row()) !== "event"
            }
          >
            <p
              class="mt-0.5 text-[10px] text-muted-foreground"
              classList={{
                "text-right": sideOf(row()) === "user",
                "pl-[26px]": sideOf(row()) !== "user",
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

  return (
    <div
      class="doppel-chat flex h-[76vh] max-h-[680px] w-[420px] max-w-[94vw] flex-col text-[13px]"
      data-testid="doppel-panel"
      data-project={props.project.slug}
    >
      <header class="flex shrink-0 items-center gap-2.5 border-b border-border-subtle px-3 py-2">
        <span
          class="grid size-9 shrink-0 place-items-center rounded-lg bg-canvas text-foreground"
          classList={{ "opacity-60": doppelPresence(v()) === "paused" }}
          data-testid="doppel-face"
          data-presence={doppelPresence(v())}
          aria-hidden="true"
        >
          <DoppelFigure
            class="size-7"
            mood={doppelMood(doppelPresence(v()), busy(), { activityFirst: true })}
            reacts
          />
        </span>
        <div class="min-w-0 flex-1">
          <p class="flex items-center gap-1.5">
            <span class="text-sm font-semibold text-foreground">doppel</span>
            <DoppelPreviewTag />
          </p>
          <p
            class="flex min-w-0 items-center gap-1 text-[11px] text-muted-foreground"
            aria-live="polite"
          >
            <span class="min-w-0 truncate" data-testid="doppel-status">
              {statusLine()}
            </span>
            <Show when={busy() && busy()!.startedAtMs > 0}>
              <DoppelElapsed since={busy()!.startedAtMs} class="shrink-0 font-mono text-[10px]" />
            </Show>
          </p>
        </div>
        <button
          type="button"
          class={ICON_BUTTON}
          aria-label="doppel settings"
          title="doppel settings"
          data-testid="doppel-settings"
          onClick={openDoppelSettings}
        >
          <GearGlyph />
        </button>
      </header>

      {/* What waits for you, pinned: a click brings the next one into view. */}
      <Show when={pinned().length > 0}>
        <button
          type="button"
          class="flex shrink-0 items-center gap-2 border-b border-border-subtle px-3 py-1.5 text-left hover:bg-hover focus-ring"
          title="Show the next one"
          data-testid="doppel-pinned"
          onClick={showPinned}
        >
          <span class="shrink-0 rounded-md bg-selected px-1.5 py-0.5 text-[11px] font-medium tabular-nums text-foreground">
            {pinned().length}
          </span>
          <span class="min-w-0 flex-1">
            <span class={`block ${SECTION_LABEL}`}>
              {pinned().length === 1 ? "needs you" : "need you"}
            </span>
            <span class="block truncate text-[12px] text-foreground">
              {pinTitle(pinned()[pinIndex() % pinned().length]!)}
            </span>
          </span>
          <ChevronRightIcon class="size-3.5 shrink-0 text-muted-foreground" />
        </button>
      </Show>

      <div class="relative min-h-0 flex-1">
        <div
          ref={(el) => (scroller = el)}
          class="h-full overflow-y-auto px-3 py-2"
          data-testid="doppel-thread"
          onScroll={(e) => {
            const box = e.currentTarget;
            setAtEnd(box.scrollHeight - box.scrollTop - box.clientHeight < NEAR_END_PX);
            if (box.scrollTop < NEAR_TOP_PX) void loadOlder();
          }}
        >
          <Show when={rows().length === 0 && !outgoingShown()}>
            <div
              class="flex h-full flex-col items-center justify-center gap-2 px-6 text-center"
              data-testid="doppel-empty-chat"
            >
              <DoppelFigure class="w-16 text-foreground" depth={3} mood="idle" still />
              <p class="text-[12px] text-muted-foreground">
                Ask doppel to look into something, or tell it what to stop flagging.
              </p>
            </div>
          </Show>
          <ol aria-label="Conversation">
            <Show when={rows().length > 0 && Object.keys(startOf()).length > 0 && atStart()}>
              <li class="doppel-row mt-2.5" data-testid="doppel-start">
                <Notice>Start of your conversation with doppel</Notice>
              </li>
            </Show>
            <For each={rows().map((r) => r.key)}>{renderRow}</For>
            <Show when={outgoingShown()}>
              {(out) => (
                <li class="doppel-row mt-2.5" data-arrived="" data-testid="doppel-outgoing">
                  <Bubble side="user" tail>
                    <span class="whitespace-pre-wrap break-words">
                      <Inline text={out().text} projects={projects()} />
                    </span>
                  </Bubble>
                </li>
              )}
            </Show>
            <Show when={sending() || busy()}>
              <li
                class="doppel-row mt-2.5 flex items-end gap-1.5"
                data-arrived=""
                data-testid="doppel-thread-busy"
              >
                <span class="mb-0.5 flex size-5 shrink-0 items-center justify-center text-foreground">
                  <DoppelFigure class="size-5" mood="idle" still />
                </span>
                <span class="doppel-bubble" data-side="doppel" data-tail="">
                  <span class="doppel-typing" aria-hidden="true">
                    <span />
                    <span />
                    <span />
                  </span>
                </span>
                <span class="mb-1.5 min-w-0 truncate text-[11px] text-muted-foreground">
                  {sending() || !busy() ? "answering…" : doppelActivityPhrase(busy()!)}
                </span>
              </li>
            </Show>
          </ol>

          {/* What "nothing needs you" covers, and what doppel could not see. */}
          <Show when={pinned().length === 0}>
            <div
              ref={(el) => {
                // Nothing waits: there is nothing further up to miss, so
                // showing this is seeing the project.
                if (!observer) saw(slug(), {});
                else {
                  observed.set(el, { slug: slug() });
                  observer.observe(el);
                }
              }}
              class="mt-3 space-y-0.5 pb-1"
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
                    data-state={doppelHydration(v().knowledge).state}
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
          </Show>
        </div>

        <Show when={!atEnd()}>
          <button
            type="button"
            class="absolute bottom-2 left-1/2 flex size-7 -translate-x-1/2 items-center justify-center rounded-full border border-border-subtle bg-popover text-muted-foreground shadow-md hover:text-foreground focus-ring"
            aria-label="Go to the newest message"
            data-testid="doppel-to-end"
            onClick={() => toEnd(true)}
          >
            <ChevronDownIcon class="size-4" />
          </button>
        </Show>
      </div>

      <Show when={hint()}>
        {(text) => (
          <p
            class="mx-3 mb-1 flex shrink-0 items-start gap-1.5 rounded-lg bg-surface-sunken px-2.5 py-1.5 text-[12px] leading-snug text-foreground"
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

      <footer class="relative shrink-0 px-3 pb-2 pt-1">
        <Show when={mentionMatches().length > 0}>
          <ul
            class="absolute inset-x-3 bottom-full z-10 mb-1 overflow-hidden rounded-xl border border-border-subtle bg-popover py-1 shadow-lg"
            role="listbox"
            aria-label="Projects"
            data-testid="doppel-mentions"
          >
            <For each={mentionMatches()}>
              {(choice, i) => (
                <li role="option" aria-selected={i() === mentionIndex() % mentionMatches().length}>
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
        <p class="mb-1 truncate px-1 text-[11px] text-foreground-subtle" data-testid="doppel-to">
          {toLine()}
        </p>
        <Show when={replying()}>
          {(r) => (
            <p
              class="mb-1 flex items-center gap-1.5 px-1 text-[11px] text-muted-foreground"
              data-testid="doppel-replying"
            >
              <span class="min-w-0 flex-1 truncate">Replying to: {firstChars(r().text, 80)}</span>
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
        <div class="flex items-end gap-1.5 rounded-[20px] border border-border-subtle bg-surface-sunken py-1 pl-3 pr-1 focus-within:border-ring">
          <textarea
            ref={(el) => (composer = el)}
            class="min-h-7 min-w-0 flex-1 resize-none bg-transparent py-1 text-[13px] leading-5 text-foreground placeholder:text-muted-foreground focus:outline-none"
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
          <button
            type="button"
            class="flex size-7 shrink-0 items-center justify-center rounded-full bg-primary text-primary-foreground transition-opacity focus-ring disabled:opacity-30"
            aria-label="Send"
            data-testid="doppel-send"
            disabled={sending() || draft().trim() === ""}
            onClick={() => void send()}
          >
            <SendGlyph />
          </button>
        </div>
        {/* What it used of its budget, a click away from where that is set. */}
        <button
          type="button"
          class="mt-1.5 flex w-full items-center gap-2 rounded-md px-1 py-0.5 text-left text-[11px] text-muted-foreground hover:text-foreground focus-ring"
          title={`${doppelFooter(v(), now())} · ${doppelTempoLabel(v().tempo)}${v().lastRun?.error ? ` Last error: ${v().lastRun!.error}` : ""} Click to set a budget.`}
          onClick={openDoppelSettings}
        >
          <Show when={doppelUsageMeter(v())}>
            {(meter) => (
              <span
                class="h-1 w-16 shrink-0 overflow-hidden rounded-full bg-selected"
                data-testid="doppel-usage-meter"
                data-level={meter().level}
                aria-hidden="true"
              >
                <span
                  class={`block h-full rounded-full ${USAGE_FILL[meter().level]}`}
                  style={{ width: `${meter().percent}%` }}
                />
              </span>
            )}
          </Show>
          <span class="min-w-0 flex-1 truncate tabular-nums" data-testid="doppel-usage">
            {doppelUsage(v())}
          </span>
        </button>
      </footer>
    </div>
  );
};

export default DoppelChat;
