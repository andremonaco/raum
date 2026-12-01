/**
 * Doppel — the developer's second self.
 *
 * To the user it is ONE thing, however many projects it watches (underneath
 * there is one ledger, memory and budget per project). In the sidebar it is
 * one quiet line: a dot and a few words. The dot is the whole presence —
 * hollow when off, dim when idle, a ring while Doppel is working, and the
 * single coloured mark in the chrome whenever it has something new for you
 * in any project (which always wins over "working").
 *
 * Clicking it (or the `open-doppel` shortcut) opens the inbox:
 *
 *   Inbox  — pinned at the top, what needs you: requests (a health check
 *            Doppel would like to run) and cards (what nobody is handling,
 *            each with its evidence and labelled actions). Below it, in its
 *            own scroll region, the conversation, and the message box.
 *   Setup  — what it watches, your standing instructions, what it knows
 *            about the project, and what it may do on its own.
 *
 * Chrome follows the sidebar's restraint rules: mono 9–11px, neutral
 * surfaces, at most one coloured mark per row.
 */

import {
  Component,
  For,
  type JSX,
  Show,
  createEffect,
  createMemo,
  createSignal,
  on,
  onCleanup,
  onMount,
} from "solid-js";
import { Dynamic } from "solid-js/web";
import { openUrl } from "@tauri-apps/plugin-opener";

import { type ProjectListItem, projectStore } from "../../stores/projectStore";
import { kindDisplayLabel } from "../../lib/agentKind";
import {
  DOPPEL_ACTION_COST,
  DOPPEL_ACTION_LABEL,
  DOPPEL_KIND_LABEL,
  DOPPEL_LESSON_KIND_LABEL,
  DOPPEL_STAGES,
  DOPPEL_WATCHES,
  type DoppelAction,
  type DoppelAutonomy,
  type DoppelDependabotMerge,
  type DoppelItem,
  type DoppelPresence,
  type DoppelProbe,
  type DoppelScope,
  type DoppelSettings,
  type DoppelStage,
  type DoppelView,
  addDoppelKnowledge,
  addDoppelRule,
  addGlobalDoppelRule,
  closeDoppelInbox,
  configureDoppel,
  dismissDoppelItem,
  doppelActions,
  doppelAge,
  doppelClosedLabel,
  doppelDraft,
  doppelEvidenceUrl,
  doppelFooter,
  doppelInbox,
  doppelInline,
  doppelOverview,
  doppelPresence,
  doppelSkipLabel,
  doppelStage,
  doppelStatusLine,
  doppelTempoLabel,
  doppelUsage,
  doppelView,
  doppelWatchLabel,
  fixDoppelItem,
  doppelPrStatus,
  doppelReceipt,
  doppelRecommendation,
  forgetDoppelKnowledge,
  forgetDoppelLesson,
  markDoppelSeen,
  openDoppelInbox,
  removeDoppelRule,
  removeGlobalDoppelRule,
  researchDoppelItem,
  restoreDoppelItem,
  runDoppelNow,
  sendToDoppel,
  setDoppelDraft,
  setDoppelEnabled,
  setDoppelPaused,
  setDoppelProbe,
  showDoppelSession,
  snoozeDoppelItem,
  startDoppelItem,
  studyWithDoppel,
} from "../../lib/doppel";
import {
  CheckIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  HARNESS_ICONS,
  LoaderIcon,
  TriangleAlertIcon,
} from "../icons";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "../ui/dropdown-menu";
import { Popover, PopoverContent, PopoverPortal, PopoverTrigger } from "../ui/popover";
import { Scrollable } from "../ui/scrollable";

const INTRO_KEY = "raum:doppel-intro-read";

/** Why a fix for a card raised from an issue, someone's pull request or the
 *  web is left to the user. */
const OUTSIDE_INPUT_NOTE =
  "Never started automatically: this came from text written outside the project.";

/** How long "Dismissed · Undo" stays in a card's place. */
const UNDO_MS = 8_000;

const ICON_BUTTON =
  "flex size-5 shrink-0 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-hover hover:text-foreground focus-ring";
const TEXT_BUTTON =
  "rounded bg-selected px-1.5 py-0.5 text-[10px] text-foreground hover:bg-hover focus-ring disabled:cursor-not-allowed disabled:opacity-50";
const QUIET_BUTTON =
  "shrink-0 rounded px-1 text-[10px] text-muted-foreground hover:bg-hover hover:text-foreground focus-ring";
/** A card's other actions, next to the one it recommends. */
const SECONDARY_BUTTON =
  "shrink-0 rounded px-1 py-0.5 text-[10px] text-muted-foreground hover:bg-hover hover:text-foreground focus-ring disabled:cursor-not-allowed disabled:opacity-50";
const SECTION_LABEL = "font-mono text-[9px] uppercase tracking-wide text-muted-foreground";
const INPUT =
  "h-6 min-w-0 flex-1 rounded bg-selected px-1.5 text-[10px] text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-ring";

function readFlag(key: string): boolean {
  try {
    return localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

function writeFlag(key: string): void {
  try {
    localStorage.setItem(key, "1");
  } catch {
    /* private mode — in-memory only */
  }
}

const MoreGlyph: Component = () => (
  <svg viewBox="0 0 24 24" class="size-3" fill="currentColor" aria-hidden="true">
    <circle cx="5" cy="12" r="1.8" />
    <circle cx="12" cy="12" r="1.8" />
    <circle cx="19" cy="12" r="1.8" />
  </svg>
);

/**
 * The dot. States differ by SHAPE as well as tone, so they survive reduced
 * motion and do not rely on colour: hollow = off, filled dim = idle, ring =
 * working, filled colour = something new.
 */
export const DoppelDot: Component<{ presence: DoppelPresence; class?: string }> = (p) => (
  <span
    class={`inline-block size-2 shrink-0 rounded-full ${p.class ?? ""}`}
    classList={{
      "border border-foreground-dim": p.presence === "off",
      "bg-foreground-dim": p.presence === "idle" || p.presence === "paused",
      "opacity-50": p.presence === "paused",
      "border-2 border-muted-foreground motion-safe:animate-pulse": p.presence === "thinking",
      "bg-info": p.presence === "attention",
    }}
    data-testid="doppel-dot"
    data-presence={p.presence}
    aria-hidden="true"
  />
);

/** Plain text with `code` runs. */
const Inline: Component<{ text: string }> = (p) => (
  <For each={doppelInline(p.text)}>
    {(run) => (
      <Show when={run.code} fallback={<>{run.text}</>}>
        <code class="rounded bg-surface-sunken px-0.5 font-mono text-[10px]">{run.text}</code>
      </Show>
    )}
  </For>
);

/** A small segmented choice — the panel's replacement for a native select. */
function Choice<T extends string | number>(p: {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
}): JSX.Element {
  return (
    <div class="flex items-center justify-between gap-2" role="radiogroup" aria-label={p.label}>
      <span class="min-w-0 flex-1 text-[10px] text-muted-foreground">{p.label}</span>
      <div class="flex shrink-0 rounded bg-surface-sunken p-px">
        <For each={p.options}>
          {(o) => (
            <button
              type="button"
              role="radio"
              aria-checked={p.value === o.value}
              class="rounded px-1.5 py-px text-[10px] focus-ring"
              classList={{
                "bg-selected text-foreground": p.value === o.value,
                "text-muted-foreground hover:text-foreground": p.value !== o.value,
              }}
              onClick={() => p.value !== o.value && p.onChange(o.value)}
            >
              {o.label}
            </button>
          )}
        </For>
      </div>
    </div>
  );
}

const Toggle: Component<{ label: string; on: boolean; onChange: (on: boolean) => void }> = (p) => (
  <button
    type="button"
    role="switch"
    aria-checked={p.on}
    aria-label={p.label}
    class="flex h-3.5 w-6 shrink-0 items-center rounded-full px-0.5 transition-colors focus-ring"
    classList={{ "bg-muted-foreground": p.on, "bg-surface-sunken": !p.on }}
    onClick={() => p.onChange(!p.on)}
  >
    <span
      class="size-2.5 rounded-full bg-background transition-transform"
      classList={{ "translate-x-2.5": p.on }}
    />
  </button>
);

/** Leading status mark of a card — its only coloured element. */
const StatusMark: Component<{ item: DoppelItem; investigating: boolean }> = (p) => (
  <span class="flex size-4 shrink-0 items-center justify-center">
    <Show
      when={p.item.status === "claimed" || p.investigating}
      fallback={
        <Show
          when={p.item.status === "landed"}
          fallback={
            <Show
              when={p.item.kind === "risk"}
              fallback={<span class="size-1.5 rounded-full bg-foreground-dim" />}
            >
              <TriangleAlertIcon class="size-3 text-warning" />
            </Show>
          }
        >
          <CheckIcon class="size-3 text-muted-foreground" />
        </Show>
      }
    >
      <LoaderIcon
        class="size-3 motion-safe:animate-spin"
        classList={{
          "text-success": p.item.status === "claimed",
          "text-muted-foreground": p.item.status !== "claimed",
        }}
      />
    </Show>
  </span>
);

const ItemCard: Component<{
  item: DoppelItem;
  view: DoppelView;
  project: ProjectListItem;
  /** Show which project the card belongs to (the all-projects scope). */
  tagged?: boolean;
  now: number;
  onHint: (hint: string | null) => void;
  /** The card was dismissed or snoozed from its menu; `verb` says how. */
  onClosed?: (verb: string) => void;
  /** Reports the card's element so the panel can tell when it was seen. */
  track?: (el: HTMLElement) => void;
}> = (p) => {
  const [open, setOpen] = createSignal(false);
  const [pending, setPending] = createSignal<"start" | "fix" | null>(null);
  const slug = () => p.project.slug;
  const investigating = () => p.view.researching.includes(p.item.id);
  const stateLabel = () => {
    if (p.item.status === "claimed") {
      const who = p.item.claimedHarness ? kindDisplayLabel(p.item.claimedHarness) : "a session";
      return `${who} is working on it`;
    }
    if (p.item.status === "landed") return "session finished — checking the result";
    if (investigating()) return "being investigated";
    const what = `${doppelStage(p.item)} · ${DOPPEL_KIND_LABEL[p.item.kind]}`;
    return p.item.research ? `${what} · investigated` : what;
  };
  const start = async () => {
    const harness = p.view.harness;
    if (!harness || pending()) return;
    setPending("start");
    await startDoppelItem({ slug: slug(), rootPath: p.project.rootPath, harness, item: p.item });
    setPending(null);
  };
  const investigate = async () => {
    const skip = await researchDoppelItem(slug(), p.item.id);
    p.onHint(skip ? doppelSkipLabel(skip) : null);
  };
  const fix = async () => {
    if (pending()) return;
    setPending("fix");
    p.onHint("Creating a worktree for the fix…");
    const error = await fixDoppelItem(slug(), p.item.id, { reportFailure: true });
    p.onHint(error ?? "Started in the background. Use “Show the session” to watch it.");
    setPending(null);
  };
  const actions = createMemo(() => doppelActions(p.item, p.view));
  const recommendation = () => doppelRecommendation(p.item, p.view);
  const [promptOpen, setPromptOpen] = createSignal(false);
  // Only worth a disclosure when the agent is told more than the title.
  const prompt = () => {
    const text = p.item.prompt.trim();
    return text && text !== p.item.title.trim() ? text : null;
  };
  const run = (action: DoppelAction) =>
    action === "start" ? start() : action === "investigate" ? investigate() : fix();
  const actionText = (action: DoppelAction) => {
    if (action === "investigate" && investigating()) return "Investigating…";
    if (action === "fix" && pending() === "fix") return "Starting…";
    return DOPPEL_ACTION_LABEL[action];
  };
  const actionDisabled = (action: DoppelAction) =>
    action === "investigate" ? investigating() : pending() !== null;
  const actionTitle = (action: DoppelAction) => {
    switch (action) {
      case "start":
        return `Opens a ${kindDisplayLabel(p.view.harness!)} session here, in this project, with this task. You stay in control of it.`;
      case "investigate":
        return `A stronger model looks into it without changing anything and reports back on this card. ${p.view.strongRunsToday} of ${p.view.dailyStrongCap} used today.`;
      case "fix": {
        const what = `Creates a new worktree and branch and starts ${kindDisplayLabel(p.view.strongHarness!)} on this task in the background, asking it to open a pull request. It appears in the dock; nothing on screen changes.`;
        return p.item.outsideInput ? `${what} ${OUTSIDE_INPUT_NOTE}` : what;
      }
    }
  };
  /** Said on the fix button of a card raised from outside text. */
  const actionNote = (action: DoppelAction) =>
    action === "fix" && p.item.outsideInput ? "never started automatically" : null;
  const actionAria = (action: DoppelAction) =>
    action === "start" ? `Start a session on: ${p.item.title}` : undefined;
  const close = (verb: string, call: () => Promise<unknown>) => {
    p.onClosed?.(verb);
    void call();
  };

  return (
    <li
      ref={(el) => p.track?.(el)}
      class="rounded px-1 py-1 hover:bg-hover"
      data-testid="doppel-item"
      data-status={p.item.status}
    >
      <div class="flex items-start gap-1">
        <StatusMark item={p.item} investigating={investigating()} />
        <button
          type="button"
          class="min-w-0 flex-1 text-left focus-ring"
          aria-expanded={open()}
          title={p.item.title}
          onClick={() => setOpen((v) => !v)}
        >
          <span
            class="block text-[11px] leading-4"
            classList={{
              "text-foreground": p.item.status === "open",
              "text-muted-foreground": p.item.status !== "open",
              truncate: !open(),
            }}
          >
            {p.item.title}
          </span>
          <span class={`block truncate ${SECTION_LABEL}`}>
            <Show when={p.tagged}>{p.project.name} · </Show>
            {stateLabel()} · {doppelAge(p.item.createdAtMs, p.now)}
          </span>
        </button>
        <DropdownMenu placement="bottom-end">
          <DropdownMenuTrigger
            as="button"
            type="button"
            class={ICON_BUTTON}
            aria-label={`More actions for: ${p.item.title}`}
          >
            <MoreGlyph />
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent class="min-w-44">
              <DropdownMenuItem
                class="text-xs"
                onSelect={() =>
                  close("Marked done", () => dismissDoppelItem(slug(), p.item.id, "already_done"))
                }
              >
                Already done
              </DropdownMenuItem>
              <DropdownMenuItem
                class="text-xs"
                onSelect={() =>
                  close("Snoozed until tomorrow", () => snoozeDoppelItem(slug(), p.item.id, 24))
                }
              >
                Remind me tomorrow
              </DropdownMenuItem>
              <Show when={p.item.status !== "open"}>
                <DropdownMenuItem
                  class="text-xs"
                  onSelect={() => void restoreDoppelItem(slug(), p.item.id)}
                >
                  Put back as open
                </DropdownMenuItem>
              </Show>
              <DropdownMenuSeparator />
              <DropdownMenuItem
                class="text-xs"
                onSelect={() =>
                  close("Dismissed", () => dismissDoppelItem(slug(), p.item.id, "not_wanted"))
                }
              >
                Dismiss — not interested
              </DropdownMenuItem>
              <DropdownMenuItem
                class="text-xs"
                onSelect={() =>
                  close("Dismissed", () => dismissDoppelItem(slug(), p.item.id, "wrong"))
                }
              >
                Dismiss — it's wrong
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenu>
      </div>

      <Show when={open()}>
        <div class="ml-5 mt-1 space-y-1 text-[10px] leading-snug text-muted-foreground">
          <p>{p.item.why}</p>
          <Show when={p.item.note}>{(note) => <p>{note()}</p>}</Show>
          <ul class="space-y-0.5">
            <For each={p.item.evidence}>
              {(e) => (
                <li class="break-words rounded bg-surface-sunken px-1 py-px font-mono text-[9px]">
                  <Show when={doppelEvidenceUrl(e)} fallback={e}>
                    {(url) => (
                      <button
                        type="button"
                        class="text-left underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring"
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
          <Show when={p.item.research}>
            {(report) => (
              <p
                class="whitespace-pre-wrap rounded bg-surface-sunken px-1.5 py-1"
                data-testid="doppel-research"
              >
                {report()}
              </p>
            )}
          </Show>
        </div>
      </Show>

      {/* Where the work went: the fix's pull request, with its checks. */}
      <Show when={p.item.pr}>
        {(pr) => (
          <p class="ml-5 mt-1 text-[10px] text-muted-foreground" data-testid="doppel-pr">
            <button
              type="button"
              class="underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring"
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

      {/* Work Doppel started runs in the background; this brings it forward. */}
      <Show when={p.item.status !== "open" && p.item.claimedBy}>
        <div class="ml-5 mt-1 flex gap-1">
          <button
            type="button"
            class={TEXT_BUTTON}
            title="Bring the session working on this into the grid"
            onClick={() => {
              if (!showDoppelSession(slug(), p.item)) {
                p.onHint("That session is no longer running.");
              }
            }}
          >
            Show the session
          </button>
        </div>
      </Show>

      {/* What a session started from here is told — often more than the
          title. Folded until asked for. */}
      <Show when={p.item.status === "open" && prompt()}>
        {(text) => (
          <div class="ml-5 mt-1" data-testid="doppel-prompt">
            <button
              type="button"
              class="flex items-center gap-0.5 text-[10px] text-muted-foreground hover:text-foreground focus-ring"
              aria-expanded={promptOpen()}
              onClick={() => setPromptOpen((o) => !o)}
            >
              <Dynamic
                component={promptOpen() ? ChevronDownIcon : ChevronRightIcon}
                class="size-2.5 shrink-0"
              />
              What the agent will be told
            </button>
            <Show when={promptOpen()}>
              <pre class="mt-0.5 max-h-32 overflow-auto whitespace-pre-wrap break-words rounded bg-surface-sunken px-1 py-0.5 font-mono text-[9px] text-muted-foreground">
                {text()}
              </pre>
            </Show>
          </div>
        )}
      </Show>

      <Show when={p.item.status === "open" && recommendation()}>
        {(line) => (
          <p class="ml-5 mt-1 text-[10px] text-muted-foreground" data-testid="doppel-recommends">
            {line()}
          </p>
        )}
      </Show>

      {/* What can be done about it — always visible, each action named for
          what it does. One is recommended, with what it costs on the
          button; the others stay available, quieter. */}
      <Show when={p.item.status === "open" && (actions().primary || actions().others.length > 0)}>
        <div class="ml-5 mt-1 flex flex-wrap items-center gap-1" data-testid="doppel-actions">
          <Show when={actions().primary}>
            {(action) => (
              <button
                type="button"
                class={TEXT_BUTTON}
                disabled={actionDisabled(action())}
                title={actionTitle(action())}
                aria-label={actionAria(action())}
                data-primary="true"
                onClick={() => void run(action())}
              >
                {actionText(action())}
                <span class="text-muted-foreground">
                  {" · "}
                  {[DOPPEL_ACTION_COST[action()], actionNote(action())].filter(Boolean).join(" · ")}
                </span>
              </button>
            )}
          </Show>
          <For each={actions().others}>
            {(action) => (
              <button
                type="button"
                class={SECONDARY_BUTTON}
                disabled={actionDisabled(action)}
                title={actionTitle(action)}
                aria-label={actionAria(action)}
                onClick={() => void run(action)}
              >
                {actionText(action)}
                <Show when={actionNote(action)}>
                  {(note) => <span class="text-foreground-dim"> · {note()}</span>}
                </Show>
              </button>
            )}
          </For>
        </div>
      </Show>
    </li>
  );
};

/** A health check Doppel would like to run — a request that needs a yes or
 *  a no, shown with the cards rather than buried in Setup. */
const ProbeRequest: Component<{
  probe: DoppelProbe;
  view: DoppelView;
  tag?: string;
  track?: (el: HTMLElement) => void;
}> = (p) => (
  <li
    ref={(el) => p.track?.(el)}
    class="rounded px-1 py-1 hover:bg-hover"
    data-testid="doppel-request"
  >
    <div class="flex items-start gap-1">
      <span class="flex size-4 shrink-0 items-center justify-center">
        <span class="size-1.5 rounded-full border border-muted-foreground" />
      </span>
      <div class="min-w-0 flex-1">
        <p class="text-[11px] leading-4 text-foreground">
          May I keep an eye on this by running a health check?
        </p>
        <p class="break-all font-mono text-[10px] text-foreground">{p.probe.command}</p>
        <p class="text-[10px] leading-snug text-muted-foreground">
          <Show when={p.tag}>{p.tag} · </Show>
          {p.probe.purpose || "shows whether the running system is healthy"}. Read-only. Runs on
          this computer with your own login, about every {p.view.settings.heartbeatMinutes || 30}{" "}
          minutes, and I only speak up when the result changes.
        </p>
        <div class="mt-1 flex gap-1">
          <button
            type="button"
            class={TEXT_BUTTON}
            aria-label={`Allow health check: ${p.probe.command}`}
            onClick={() => void setDoppelProbe(p.view.projectSlug, p.probe.id, "allowed")}
          >
            Allow
          </button>
          <button
            type="button"
            class={QUIET_BUTTON}
            aria-label={`Do not run: ${p.probe.command}`}
            onClick={() => void setDoppelProbe(p.view.projectSlug, p.probe.id, "denied")}
          >
            Not this one
          </button>
        </div>
      </div>
    </div>
  </li>
);

const AUTONOMY: { value: DoppelAutonomy; label: string }[] = [
  { value: "auto", label: "on its own" },
  { value: "ask", label: "when I click" },
  { value: "off", label: "never" },
];

/** Setup: what it watches, your instructions, what it knows, what it may do. */
const Setup: Component<{ view: DoppelView; onHint: (hint: string | null) => void }> = (p) => {
  const [rule, setRule] = createSignal("");
  const [ruleEverywhere, setRuleEverywhere] = createSignal(false);
  const [fact, setFact] = createSignal("");
  const [asCheck, setAsCheck] = createSignal(false);
  const [shown, setShown] = createSignal<string | null>(null);
  const v = () => p.view;
  const slug = () => v().projectSlug;
  const k = () => v().knowledge;
  const set = (patch: Partial<DoppelSettings>) => void configureDoppel(v(), patch);

  const mutedHere = (watch: string) => v().rules.find((r) => r.watch === watch);
  const mutedEverywhere = (watch: string) => v().globalMuted.includes(watch);
  const setWatching = (watch: { id: string; label: string }, on: boolean) => {
    if (!on) {
      void addDoppelRule(slug(), `Do not flag: ${watch.label}`, watch.id);
      return;
    }
    const here = mutedHere(watch.id);
    if (here) void removeDoppelRule(slug(), here.id);
    if (mutedEverywhere(watch.id)) void removeGlobalDoppelRule({ watch: watch.id });
  };
  const addRule = () => {
    const text = rule().trim();
    if (!text) return;
    setRule("");
    void (ruleEverywhere() ? addGlobalDoppelRule(text) : addDoppelRule(slug(), text));
  };
  const addFact = async () => {
    const text = fact().trim();
    if (!text) return;
    const refused = await addDoppelKnowledge(slug(), text, asCheck());
    p.onHint(refused);
    if (!refused) setFact("");
  };
  const instructions = () => v().rules.filter((r) => !r.watch || r.learned);

  return (
    <div class="space-y-3 px-1 py-1" data-testid="doppel-setup">
      <section data-testid="doppel-watches">
        <h3 class={SECTION_LABEL}>What it watches in this project</h3>
        <ul class="mt-1 space-y-1">
          <For each={DOPPEL_WATCHES}>
            {(w) => {
              const off = () => Boolean(mutedHere(w.id)) || mutedEverywhere(w.id);
              return (
                <li class="flex items-center gap-2 text-[10px]" data-watch={w.id}>
                  <Toggle
                    label={`Watch: ${w.label}`}
                    on={!off()}
                    onChange={(on) => setWatching(w, on)}
                  />
                  <span class="min-w-0 flex-1 text-muted-foreground">
                    {w.label}
                    <Show when={mutedEverywhere(w.id)}>
                      <span> · off in all projects</span>
                    </Show>
                    <Show when={mutedHere(w.id)?.learned}>
                      <span> · it stopped by itself — you kept ignoring these</span>
                    </Show>
                    <Show when={!off() && v().blind[w.id]}>
                      {(reason) => <span class="text-foreground"> · can't read: {reason()}</span>}
                    </Show>
                  </span>
                  <Show when={off() && !mutedEverywhere(w.id)}>
                    <button
                      type="button"
                      class={QUIET_BUTTON}
                      title="Stop watching this in every project"
                      onClick={() => void addGlobalDoppelRule(`Do not flag: ${w.label}`, w.id)}
                    >
                      off everywhere
                    </button>
                  </Show>
                </li>
              );
            }}
          </For>
        </ul>
        <For each={v().suggestGlobalMute}>
          {(watch) => (
            <p
              class="mt-1 flex items-center gap-1 text-[10px] text-muted-foreground"
              data-testid="doppel-suggest"
            >
              <span class="min-w-0 flex-1">
                You switched off "{doppelWatchLabel(watch).toLowerCase()}" in several projects.
              </span>
              <button
                type="button"
                class={TEXT_BUTTON}
                onClick={() =>
                  void addGlobalDoppelRule(`Do not flag: ${doppelWatchLabel(watch)}`, watch)
                }
              >
                Off everywhere
              </button>
            </p>
          )}
        </For>
      </section>

      <section data-testid="doppel-rules">
        <h3 class={SECTION_LABEL}>Your instructions</h3>
        <ul class="mt-1 space-y-0.5 text-[10px] text-muted-foreground">
          <For each={instructions()}>
            {(r) => (
              <li class="flex items-start gap-1" data-learned={r.learned ? "true" : undefined}>
                <span class="min-w-0 flex-1 break-words">
                  {r.text}
                  <Show when={r.learned}>
                    <span> · it learned this</span>
                  </Show>
                </span>
                <button
                  type="button"
                  class={QUIET_BUTTON}
                  aria-label={`Remove instruction: ${r.text}`}
                  onClick={() => void removeDoppelRule(slug(), r.id)}
                >
                  remove
                </button>
              </li>
            )}
          </For>
          <For each={v().globalInstructions}>
            {(text) => (
              <li class="flex items-start gap-1">
                <span class="min-w-0 flex-1 break-words">{text} · all projects</span>
                <button
                  type="button"
                  class={QUIET_BUTTON}
                  aria-label={`Remove global instruction: ${text}`}
                  onClick={() => void removeGlobalDoppelRule({ text })}
                >
                  remove
                </button>
              </li>
            )}
          </For>
        </ul>
        <div class="mt-1 flex gap-1">
          <input
            class={INPUT}
            placeholder="e.g. never touch the migrations folder"
            aria-label="New instruction"
            value={rule()}
            onInput={(e) => setRule(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") addRule();
            }}
          />
          <button type="button" class={TEXT_BUTTON} onClick={addRule}>
            Add
          </button>
        </div>
        <label class="mt-1 flex items-center gap-1.5 text-[10px] text-muted-foreground">
          <Toggle label="For all projects" on={ruleEverywhere()} onChange={setRuleEverywhere} />
          for all projects
        </label>
        <p class="mt-1 text-[10px] text-muted-foreground">
          You can also just tell it in the conversation: "stop flagging Dependabot PRs".
        </p>
      </section>

      <section data-testid="doppel-knowledge">
        <h3 class={SECTION_LABEL}>What it knows about this project</h3>
        <Show
          when={k().facts.length + k().probes.length > 0}
          fallback={
            <p class="mt-1 text-[10px] text-muted-foreground">
              {k().lastStudyMs > 0
                ? "It found nothing about how this project is deployed."
                : "It has not studied this project yet."}
            </p>
          }
        >
          <ul class="mt-1 space-y-0.5 text-[10px] text-muted-foreground">
            <For each={k().facts}>
              {(f) => (
                <li class="flex items-start gap-1" data-testid="doppel-fact">
                  <span class="min-w-0 flex-1 break-words">{f.text}</span>
                  <button
                    type="button"
                    class={QUIET_BUTTON}
                    aria-label={`Forget: ${f.text}`}
                    onClick={() => void forgetDoppelKnowledge(slug(), f.id)}
                  >
                    forget
                  </button>
                </li>
              )}
            </For>
          </ul>
          <Show when={k().probes.length > 0}>
            <h4 class={`mt-2 ${SECTION_LABEL}`}>Health checks</h4>
            <ul class="mt-1 space-y-1 text-[10px] text-muted-foreground">
              <For each={k().probes}>
                {(probe) => (
                  <li data-testid="doppel-probe" data-status={probe.status}>
                    <div class="flex items-start gap-1">
                      <button
                        type="button"
                        class="min-w-0 flex-1 text-left focus-ring"
                        aria-expanded={shown() === probe.id}
                        onClick={() => setShown((cur) => (cur === probe.id ? null : probe.id))}
                      >
                        <span class="block break-all font-mono text-[10px] text-foreground">
                          {probe.command}
                        </span>
                        <span class="block">
                          {probe.purpose}
                          {probe.status === "proposed" && " · waiting for your answer"}
                          {probe.status === "denied" && " · you said no"}
                          {probe.status === "allowed" &&
                            (probe.lastRunMs > 0
                              ? probe.lastExit === 0
                                ? " · last run fine"
                                : ` · last run failed (exit ${probe.lastExit ?? "?"})`
                              : " · runs soon")}
                        </span>
                      </button>
                      <Show when={probe.status !== "allowed"}>
                        <button
                          type="button"
                          class={TEXT_BUTTON}
                          aria-label={`Allow health check: ${probe.command}`}
                          onClick={() => void setDoppelProbe(slug(), probe.id, "allowed")}
                        >
                          Allow
                        </button>
                      </Show>
                      <Show when={probe.status === "allowed"}>
                        <button
                          type="button"
                          class={QUIET_BUTTON}
                          aria-label={`Do not run: ${probe.command}`}
                          onClick={() => void setDoppelProbe(slug(), probe.id, "denied")}
                        >
                          stop
                        </button>
                      </Show>
                    </div>
                    <Show when={shown() === probe.id && probe.lastOutput}>
                      <pre class="mt-0.5 max-h-32 overflow-auto whitespace-pre-wrap break-all rounded bg-surface-sunken px-1 py-0.5 font-mono text-[9px]">
                        {probe.lastOutput}
                      </pre>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
          </Show>
        </Show>
        <div class="mt-1 flex gap-1">
          <input
            class={INPUT}
            placeholder={
              asCheck() ? "e.g. fly status -a my-app" : "e.g. production runs on Fly.io, app my-app"
            }
            aria-label={asCheck() ? "New health check" : "New fact"}
            value={fact()}
            onInput={(e) => setFact(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void addFact();
            }}
          />
          <button type="button" class={TEXT_BUTTON} onClick={() => void addFact()}>
            Add
          </button>
        </div>
        <div class="mt-1 flex items-center justify-between gap-2 text-[10px] text-muted-foreground">
          <label class="flex items-center gap-1.5">
            <Toggle label="It is a health check" on={asCheck()} onChange={setAsCheck} />
            it is a read-only command to run
          </label>
          <button
            type="button"
            class={QUIET_BUTTON}
            disabled={v().running}
            title="Reads which commands were run in this project's sessions and its infrastructure files again"
            onClick={() =>
              void studyWithDoppel(slug()).then((skip) =>
                p.onHint(skip ? doppelSkipLabel(skip) : null),
              )
            }
          >
            study the project again
          </button>
        </div>
      </section>

      <section data-testid="doppel-lessons">
        <h3 class={SECTION_LABEL}>What it has learned about you</h3>
        <Show
          when={v().lessons.length > 0}
          fallback={
            <p class="mt-1 text-[10px] text-muted-foreground">
              Nothing yet. Doppel thinks its reports over once a few have been acted on or
              dismissed.
            </p>
          }
        >
          <ul class="mt-1 space-y-0.5 text-[10px] text-muted-foreground">
            <For each={v().lessons}>
              {(lesson) => (
                <li class="flex items-start gap-1" data-testid="doppel-lesson">
                  <span class="min-w-0 flex-1 break-words">
                    <span class={SECTION_LABEL}>
                      {DOPPEL_LESSON_KIND_LABEL[lesson.kind] ?? lesson.kind}
                    </span>{" "}
                    {lesson.text}
                  </span>
                  <button
                    type="button"
                    class={QUIET_BUTTON}
                    aria-label={`Forget: ${lesson.text}`}
                    onClick={() => void forgetDoppelLesson(slug(), lesson.id)}
                  >
                    forget
                  </button>
                </li>
              )}
            </For>
          </ul>
        </Show>
      </section>

      <section class="space-y-1.5" data-testid="doppel-settings">
        <h3 class={SECTION_LABEL}>What it may do — applies to all projects</h3>
        <Choice
          label="Have a stronger model investigate something broken"
          value={v().settings.research}
          options={AUTONOMY}
          onChange={(research) => set({ research })}
        />
        <Choice
          label="Fix something in a new worktree and open a pull request"
          value={v().settings.fix}
          options={AUTONOMY}
          onChange={(fix) => set({ fix })}
        />
        <Choice
          label="Run the health checks it proposes"
          value={v().settings.observe}
          options={[
            { value: "auto", label: "on its own" },
            { value: "ask", label: "after I allow each" },
            { value: "off", label: "never" },
          ]}
          onChange={(observe) => set({ observe })}
        />
        <Choice<DoppelDependabotMerge>
          label="Merge Dependabot pull requests once every check is green"
          value={v().settings.autoMergeDependabot}
          options={[
            { value: "off", label: "never" },
            { value: "patch", label: "patch" },
            { value: "minor", label: "patch + minor" },
          ]}
          onChange={(autoMergeDependabot) => set({ autoMergeDependabot })}
        />
        <Choice<number>
          label="Check connected services (GitHub, health checks)"
          value={v().settings.heartbeatMinutes}
          options={[
            { value: 0, label: "off" },
            { value: 15, label: "15 min" },
            { value: 30, label: "30 min" },
            { value: 60, label: "hourly" },
          ]}
          onChange={(heartbeatMinutes) => set({ heartbeatMinutes })}
        />
        <p class="text-[10px] text-muted-foreground">
          Stronger model: {v().strongHarness ? kindDisplayLabel(v().strongHarness!) : "none"}
          {v().strongModel ? ` · ${v().strongModel}` : " · its own default"}. Quiet projects are
          checked less often than these settings say.
        </p>
      </section>
    </div>
  );
};

type Tab = "inbox" | "setup";

/** A card that was just dismissed or snoozed, kept in its place for a
 *  moment so it can be taken back. */
interface Closing {
  slug: string;
  item: DoppelItem;
  verb: string;
  /** Only an open card can be put back as it was; restoring a claimed one
   *  would drop its session. */
  undo: boolean;
}

/** The inbox. `view` is the active project's; `others` are the remaining
 *  projects Doppel watches. Exported for tests; mounted inside the popover. */
export const DoppelPanel: Component<{
  view: DoppelView;
  project: ProjectListItem;
  others?: { view: DoppelView; project: ProjectListItem }[];
  /** Put the cursor in the message box as the panel opens. */
  focusComposer?: boolean;
  /** Open on every project's cards (a toast about another project). */
  initialScope?: DoppelScope;
}> = (props) => {
  const [tab, setTab] = createSignal<Tab>("inbox");
  // oxlint-disable-next-line solid/reactivity
  const [scope, setScope] = createSignal<DoppelScope>(props.initialScope ?? "project");
  const [stage, setStage] = createSignal<DoppelStage | null>(null);
  const [closedOpen, setClosedOpen] = createSignal(false);
  const [hint, setHint] = createSignal<string | null>(null);
  // oxlint-disable-next-line solid/reactivity
  const [draft, setDraftSignal] = createSignal(doppelDraft(props.view.projectSlug));
  const [sending, setSending] = createSignal(false);
  const [introRead, setIntroRead] = createSignal(readFlag(INTRO_KEY));
  const [now, setNow] = createSignal(Date.now());
  let threadBox: HTMLDivElement | undefined;
  let composer: HTMLTextAreaElement | undefined;

  const v = () => props.view;
  const slug = () => v().projectSlug;
  // A brief is about the time before this visit, and marking the project
  // seen ends it; so each project's is taken once, the first time it is
  // shown, and kept for as long as the panel is open.
  const briefs = new Map<string, string | null>();
  const briefOf = (view: DoppelView): string | null => {
    if (!briefs.has(view.projectSlug)) briefs.set(view.projectSlug, view.brief);
    return briefs.get(view.projectSlug) ?? null;
  };
  const [closing, setClosing] = createSignal<Record<string, Closing>>({});
  const closingKey = (slug: string, id: string) => `${slug}:${id}`;
  const setDraft = (text: string) => {
    setDraftSignal(text);
    setDoppelDraft(slug(), text);
  };
  const sources = createMemo(() => {
    const here = { view: v(), project: props.project };
    return scope() === "all"
      ? [here, ...(props.others ?? []).filter((o) => o.view.enabled)]
      : [here];
  });
  const cards = createMemo(() =>
    sources()
      .flatMap((s) => {
        const live = s.view.items.map((item) => ({ item, ...s }));
        // A card just dismissed keeps its place until its undo runs out.
        const gone = Object.values(closing())
          .filter(
            (c) => c.slug === s.view.projectSlug && !s.view.items.some((i) => i.id === c.item.id),
          )
          .map((c) => ({ item: c.item, ...s }));
        return [...live, ...gone];
      })
      .sort(
        (a, b) =>
          DOPPEL_STAGES.indexOf(doppelStage(a.item)) - DOPPEL_STAGES.indexOf(doppelStage(b.item)) ||
          a.item.createdAtMs - b.item.createdAtMs,
      ),
  );
  const shown = createMemo(() => {
    const only = stage();
    return only ? cards().filter((c) => doppelStage(c.item) === only) : cards();
  });
  const requests = createMemo(() =>
    sources().flatMap((s) =>
      s.view.knowledge.probes
        .filter((probe) => probe.status === "proposed")
        .map((probe) => ({ probe, ...s })),
    ),
  );
  const stageCount = (s: DoppelStage) => cards().filter((c) => doppelStage(c.item) === s).length;
  const thread = createMemo(() =>
    sources()
      .flatMap((s) => s.view.thread.map((m) => ({ m, ...s })))
      .sort((a, b) => a.m.atMs - b.m.atMs || a.m.seq - b.m.seq),
  );
  const closed = createMemo(() =>
    sources()
      .flatMap((s) => s.view.closed.map((item) => ({ item, ...s })))
      .sort((a, b) => b.item.updatedAtMs - a.item.updatedAtMs),
  );
  const itemTitle = (view: DoppelView, id: string | undefined) =>
    id ? [...view.items, ...view.closed].find((i) => i.id === id)?.title : undefined;
  const hasOthers = () => (props.others ?? []).some((o) => o.view.enabled);
  const receipt = createMemo(() =>
    doppelReceipt(
      sources().map((s) => s.view),
      now(),
    ),
  );

  // ── What was seen ────────────────────────────────────────────────────
  // Opening the inbox is not reading it. A project counts as seen once its
  // content was on screen: one of its cards or requests, or — when it has
  // none — its brief or one of its messages. A card below the fold of the
  // pinned zone, or another project's card the "All projects" switch has
  // not revealed, was not seen. Without IntersectionObserver (tests, old
  // webviews) whatever is rendered counts as seen.
  const viewOf = (s: string) =>
    s === slug() ? v() : props.others?.find((o) => o.view.projectSlug === s)?.view;
  const sawCards = new Map<string, Set<string>>();
  const sawCard = new Set<string>();
  const marked = new Set<string>();
  const due = new Set<string>();
  let flushQueued = false;
  const flushSeen = () => {
    flushQueued = false;
    for (const s of due) {
      const view = viewOf(s);
      const hasCards =
        cards().some((c) => c.view.projectSlug === s) ||
        requests().some((r) => r.view.projectSlug === s);
      if (!view || (hasCards && !sawCard.has(s))) continue;
      // Once per opening, and again for whatever arrives while it is open.
      if (marked.has(s) && view.unseen === 0) continue;
      marked.add(s);
      void markDoppelSeen(s, [...(sawCards.get(s) ?? [])]);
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
  // A ref callback: it runs once per element, and what it reads later (in
  // the observer's callback) is read on purpose untracked.
  const track =
    (s: string, what: { card?: boolean; id?: string } = {}) =>
    // oxlint-disable-next-line solid/reactivity
    (el: HTMLElement) => {
      if (!observer) {
        saw(s, what);
        return;
      }
      observed.set(el, { slug: s, ...what });
      observer.observe(el);
    };

  const undoTimers = new Set<ReturnType<typeof setTimeout>>();
  onCleanup(() => undoTimers.forEach(clearTimeout));
  const onClosed = (view: DoppelView, item: DoppelItem, verb: string) => {
    const key = closingKey(view.projectSlug, item.id);
    setClosing((c) => ({
      ...c,
      [key]: { slug: view.projectSlug, item: { ...item }, verb, undo: item.status === "open" },
    }));
    const timer = setTimeout(() => {
      undoTimers.delete(timer);
      forget(key);
    }, UNDO_MS);
    undoTimers.add(timer);
  };
  const forget = (key: string) =>
    setClosing((c) => {
      const { [key]: _gone, ...rest } = c;
      return rest;
    });
  const undo = (entry: Closing) => {
    forget(closingKey(entry.slug, entry.item.id));
    void restoreDoppelItem(entry.slug, entry.item.id);
  };

  onMount(() => {
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    onCleanup(() => clearInterval(timer));
    // Start at the newest message; from then on only follow new ones when
    // the reader is already at the bottom.
    if (threadBox) threadBox.scrollTop = threadBox.scrollHeight;
    if (props.focusComposer) composer?.focus();
  });
  createEffect(
    on(
      () => thread().length,
      () => {
        const box = threadBox;
        if (!box) return;
        const nearBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 48;
        if (nearBottom) queueMicrotask(() => (box.scrollTop = box.scrollHeight));
      },
      { defer: true },
    ),
  );
  // The message box grows with what is typed, up to a few lines.
  createEffect(() => {
    draft();
    if (!composer) return;
    composer.style.height = "auto";
    composer.style.height = `${Math.min(composer.scrollHeight, 96)}px`;
  });

  const send = async () => {
    const text = draft().trim();
    if (!text || sending()) return;
    setDraft("");
    setSending(true);
    setHint(null);
    const skip = await sendToDoppel(slug(), text);
    setSending(false);
    if (skip) {
      // Nothing was sent to a model: give the text back.
      setDraft(text);
      setHint(doppelSkipLabel(skip));
    }
  };
  const checkNow = async () => {
    setHint("Checking…");
    const skip = await runDoppelNow(slug());
    setHint(skip ? doppelSkipLabel(skip) : null);
  };
  const dismissIntro = () => {
    writeFlag(INTRO_KEY);
    setIntroRead(true);
  };

  return (
    <div
      class="flex h-[72vh] max-h-[640px] w-[400px] max-w-[92vw] flex-col text-xs"
      data-testid="doppel-panel"
    >
      <header class="flex shrink-0 items-center gap-1.5 border-b border-border-subtle px-2 py-1.5">
        <DoppelDot presence={doppelPresence(v())} />
        <span class="text-[11px] text-foreground">Doppel</span>
        <span
          class="shrink-0 rounded border border-border-subtle px-1 font-mono text-[9px] uppercase tracking-wide text-muted-foreground"
          title="Doppel is a preview feature. It works, but its behaviour, settings and stored state may still change between releases."
          data-testid="doppel-preview"
        >
          Preview
        </span>
        <span class="min-w-0 flex-1 truncate text-[10px] text-muted-foreground">
          {doppelStatusLine(v())}
        </span>
        <div class="flex shrink-0 rounded bg-surface-sunken p-px" role="tablist" aria-label="View">
          <For each={["inbox", "setup"] as const}>
            {(t) => (
              <button
                type="button"
                role="tab"
                aria-selected={tab() === t}
                class="rounded px-1.5 py-px text-[10px] focus-ring"
                classList={{
                  "bg-selected text-foreground": tab() === t,
                  "text-muted-foreground hover:text-foreground": tab() !== t,
                }}
                onClick={() => setTab(t)}
              >
                {t === "inbox" ? "Inbox" : "Setup"}
              </button>
            )}
          </For>
        </div>
        <DropdownMenu placement="bottom-end">
          <DropdownMenuTrigger
            as="button"
            type="button"
            class={ICON_BUTTON}
            aria-label="Doppel options"
          >
            <MoreGlyph />
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent class="min-w-52">
              <DropdownMenuItem
                class="text-xs"
                disabled={v().running}
                onSelect={() => void checkNow()}
              >
                Check this project now
              </DropdownMenuItem>
              <DropdownMenuItem
                class="text-xs"
                onSelect={() => void setDoppelPaused(slug(), !v().paused)}
              >
                {v().paused ? "Resume for this project" : "Pause for this project"}
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem class="text-xs" onSelect={() => void setDoppelEnabled(false)}>
                Turn Doppel off everywhere
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenu>
      </header>

      <Show
        when={tab() === "inbox"}
        fallback={
          <Scrollable class="min-h-0 flex-1 px-1 py-1">
            <Setup view={v()} onHint={setHint} />
          </Scrollable>
        }
      >
        {/* Lifecycle strip: where things are piling up, idea to running system. */}
        <nav
          class="flex shrink-0 items-center gap-0.5 border-b border-border-subtle px-1.5 py-1"
          aria-label="Lifecycle"
          data-testid="doppel-lifecycle"
        >
          <Show when={hasOthers()}>
            <button
              type="button"
              class="shrink-0 rounded px-1 py-px text-[10px] focus-ring"
              classList={{
                "bg-selected text-foreground": scope() === "all",
                "text-muted-foreground hover:bg-hover": scope() !== "all",
              }}
              aria-pressed={scope() === "all"}
              title="Show cards and messages from every project"
              data-testid="doppel-scope"
              onClick={() => setScope((s) => (s === "all" ? "project" : "all"))}
            >
              {scope() === "all" ? "All projects" : props.project.name}
            </button>
          </Show>
          <For each={DOPPEL_STAGES}>
            {(s) => (
              <button
                type="button"
                class="flex-1 rounded px-0.5 py-px font-mono text-[9px] uppercase tracking-wide focus-ring"
                classList={{
                  "bg-selected text-foreground": stage() === s,
                  "text-foreground hover:bg-hover": stage() !== s && stageCount(s) > 0,
                  "text-muted-foreground hover:bg-hover": stage() !== s && stageCount(s) === 0,
                }}
                aria-pressed={stage() === s}
                data-stage={s}
                onClick={() => setStage((cur) => (cur === s ? null : s))}
              >
                {s}
                <Show when={stageCount(s) > 0}> {stageCount(s)}</Show>
              </button>
            )}
          </For>
        </nav>

        {/* What needs you — pinned, its own scroll, never pushed away by the
            conversation. */}
        <Scrollable class="max-h-[46%] shrink-0 px-1 py-1" data-testid="doppel-pinned">
          <For each={sources()}>
            {(src) => (
              <Show when={briefOf(src.view)}>
                {(text) => (
                  <p
                    ref={(el) => track(src.view.projectSlug)(el)}
                    class="mb-1 rounded bg-surface-sunken px-1.5 py-1 text-[10px] leading-snug text-muted-foreground"
                    data-testid="doppel-brief"
                  >
                    <Show when={scope() === "all"}>{src.project.name} · </Show>
                    {text()}
                  </p>
                )}
              </Show>
            )}
          </For>
          <Show when={!introRead()}>
            <div
              class="mb-1 space-y-1 rounded bg-surface-sunken px-1.5 py-1.5 text-[10px] leading-snug text-muted-foreground"
              data-testid="doppel-intro"
            >
              <p class="text-foreground">Doppel is on. It is a preview: expect it to change.</p>
              <p>
                In the background it reads what your sessions finish with and which commands they
                ran, checks GitHub through your <code>gh</code> login, and looks up your
                dependencies online. It runs your own harness on a small model, so it uses some of
                that plan; today's use is shown at the bottom. Anything that changes code, runs a
                command against your infrastructure or uses a stronger model waits for your click.
              </p>
              <div class="flex gap-1">
                <button type="button" class={TEXT_BUTTON} onClick={dismissIntro}>
                  Got it
                </button>
                <button
                  type="button"
                  class={QUIET_BUTTON}
                  onClick={() => void setDoppelPaused(slug(), true)}
                >
                  Pause for this project
                </button>
                <button
                  type="button"
                  class={QUIET_BUTTON}
                  onClick={() => void setDoppelEnabled(false)}
                >
                  Turn it off
                </button>
              </div>
            </div>
          </Show>
          <Show
            when={shown().length + requests().length > 0}
            fallback={
              <p
                // Nothing pinned for this project: there is nothing below a
                // fold to miss, so showing this is seeing it.
                ref={(el) => {
                  if (!stage() && scope() === "project") track(slug())(el);
                }}
                class="px-1 py-1 text-[10px] leading-snug text-muted-foreground"
                data-testid="doppel-empty"
              >
                <Show when={!stage()} fallback={`Nothing open in ${stage()}.`}>
                  {/* What "nothing" covers, and what Doppel could not see. */}
                  <span class="block" data-testid="doppel-receipt">
                    {receipt().line}
                  </span>
                  <Show when={receipt().blind}>
                    {(line) => (
                      <span class="block text-foreground-dim" data-testid="doppel-blind">
                        {line()}
                      </span>
                    )}
                  </Show>
                </Show>
              </p>
            }
          >
            <ul>
              <Show when={!stage()}>
                <For each={requests()}>
                  {(r) => (
                    <ProbeRequest
                      probe={r.probe}
                      view={r.view}
                      tag={scope() === "all" ? r.project.name : undefined}
                      track={track(r.view.projectSlug, { card: true })}
                    />
                  )}
                </For>
              </Show>
              <For each={shown()}>
                {(c) => (
                  <Show
                    when={closing()[closingKey(c.view.projectSlug, c.item.id)]}
                    fallback={
                      <ItemCard
                        item={c.item}
                        view={c.view}
                        project={c.project}
                        tagged={scope() === "all"}
                        now={now()}
                        onHint={setHint}
                        onClosed={(verb) => onClosed(c.view, c.item, verb)}
                        track={track(c.view.projectSlug, { card: true, id: c.item.id })}
                      />
                    }
                  >
                    {(entry) => (
                      <li
                        class="flex items-center gap-1 rounded px-1 py-1 text-[10px] text-muted-foreground"
                        role="status"
                        data-testid="doppel-undo"
                      >
                        <span class="size-4 shrink-0" />
                        <span class="min-w-0 flex-1 truncate" title={entry().item.title}>
                          {entry().verb} · {entry().item.title}
                        </span>
                        <Show when={entry().undo}>
                          <button
                            type="button"
                            class={QUIET_BUTTON}
                            aria-label={`Undo: ${entry().item.title}`}
                            onClick={() => undo(entry())}
                          >
                            Undo
                          </button>
                        </Show>
                      </li>
                    )}
                  </Show>
                )}
              </For>
            </ul>
          </Show>

          <Show when={closed().length > 0}>
            <button
              type="button"
              class={`mt-0.5 flex w-full items-center gap-1 px-1 py-1 text-left hover:text-foreground focus-ring ${SECTION_LABEL}`}
              aria-expanded={closedOpen()}
              onClick={() => setClosedOpen((o) => !o)}
            >
              <Dynamic
                component={closedOpen() ? ChevronDownIcon : ChevronRightIcon}
                class="size-2.5 shrink-0"
              />
              Recently closed {closed().length}
            </button>
            <Show when={closedOpen()}>
              <ul>
                <For each={closed()}>
                  {(c) => (
                    <li
                      class="flex items-start gap-1 rounded px-1 py-0.5 hover:bg-hover"
                      data-testid="doppel-closed-item"
                    >
                      <span class="flex size-4 shrink-0 items-center justify-center">
                        <Show
                          when={c.item.status === "done"}
                          fallback={<span class="size-1 rounded-full bg-foreground-dim" />}
                        >
                          <CheckIcon class="size-3 text-success" />
                        </Show>
                      </span>
                      <span class="min-w-0 flex-1" title={c.item.title}>
                        <span
                          class="block truncate text-[10px] text-muted-foreground"
                          classList={{ "line-through": c.item.status !== "snoozed" }}
                        >
                          {c.item.title}
                        </span>
                        <span class="block truncate text-[10px] text-muted-foreground">
                          {doppelClosedLabel(c.item)} · {doppelAge(c.item.updatedAtMs, now())}
                        </span>
                      </span>
                      <button
                        type="button"
                        class={QUIET_BUTTON}
                        onClick={() => void restoreDoppelItem(c.view.projectSlug, c.item.id)}
                      >
                        restore
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          </Show>
        </Scrollable>

        {/* The conversation — its own scroll region, next to the message box. */}
        <div
          ref={(el) => (threadBox = el)}
          class="min-h-0 flex-1 overflow-y-auto border-t border-border-subtle px-2 py-1.5"
          data-testid="doppel-thread"
        >
          <Show
            when={thread().length > 0}
            fallback={
              <p class="text-[10px] text-muted-foreground">
                Ask it to look into something, or tell it what to stop flagging.
              </p>
            }
          >
            <ol class="space-y-1.5" aria-label="Conversation">
              <For each={thread()}>
                {(t) => (
                  <li
                    ref={(el) => track(t.view.projectSlug)(el)}
                    class="text-[11px] leading-snug"
                    classList={{
                      "ml-6 rounded bg-selected px-1.5 py-1 text-foreground": t.m.role === "user",
                      "text-foreground": t.m.role === "doppel",
                      "text-[10px] text-muted-foreground": t.m.role === "event",
                    }}
                    data-testid="doppel-message"
                    data-role={t.m.role}
                  >
                    <Show when={t.m.role !== "event" && itemTitle(t.view, t.m.itemId)}>
                      {(title) => (
                        <span class={`block truncate ${SECTION_LABEL}`} title={title()}>
                          re: {title()}
                        </span>
                      )}
                    </Show>
                    <span class="whitespace-pre-wrap break-words">
                      <Inline text={t.m.text} />
                    </span>
                    <span class="text-[10px] text-muted-foreground">
                      {" "}
                      · <Show when={scope() === "all"}>{t.project.name} · </Show>
                      {doppelAge(t.m.atMs, now())}
                    </span>
                  </li>
                )}
              </For>
              <Show when={sending() || v().running}>
                <li class="flex items-center gap-1 text-[10px] text-muted-foreground">
                  <LoaderIcon class="size-2.5 motion-safe:animate-spin" />
                  {sending() ? "answering — this takes a few seconds…" : "checking…"}
                </li>
              </Show>
            </ol>
          </Show>
        </div>

        <div class="shrink-0 border-t border-border-subtle px-2 pt-1.5">
          <div class="flex items-end gap-1">
            <textarea
              ref={(el) => (composer = el)}
              class="min-h-7 min-w-0 flex-1 resize-none rounded bg-selected px-1.5 py-1 text-[11px] text-foreground placeholder:text-muted-foreground focus:outline-none focus:ring-1 focus:ring-ring"
              rows={1}
              placeholder={`Message Doppel about ${props.project.name}…`}
              aria-label="Message Doppel"
              value={draft()}
              onInput={(e) => setDraft(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void send();
                }
              }}
            />
            <button
              type="button"
              class={TEXT_BUTTON}
              disabled={sending() || draft().trim() === ""}
              onClick={() => void send()}
            >
              {sending() ? "…" : "Send"}
            </button>
          </div>
        </div>
      </Show>

      <footer class="shrink-0 px-2 pb-1.5 pt-1">
        <Show when={hint()}>
          {(text) => (
            <p
              class="mb-1 flex items-start gap-1 rounded bg-surface-sunken px-1.5 py-1 text-[10px] leading-snug text-foreground"
              role="status"
              data-testid="doppel-hint"
            >
              <span class="min-w-0 flex-1 break-words">{text()}</span>
              <button
                type="button"
                class={QUIET_BUTTON}
                aria-label="Dismiss"
                onClick={() => setHint(null)}
              >
                ×
              </button>
            </p>
          )}
        </Show>
        <p
          class="truncate font-mono text-[9px] text-muted-foreground"
          title={`${doppelTempoLabel(v().tempo)}${v().lastRun?.error ? ` Last error: ${v().lastRun!.error}` : ""}`}
          data-testid="doppel-footer"
        >
          <Show when={v().harness} keyed>
            {(h) => (
              <Dynamic component={HARNESS_ICONS[h]} class="mr-1 inline size-2.5 align-[-1px]" />
            )}
          </Show>
          {doppelFooter(v(), now())}
        </p>
        <p
          class="truncate font-mono text-[9px] text-muted-foreground"
          title={doppelTempoLabel(v().tempo)}
          data-testid="doppel-usage"
        >
          {v().tempo} · {doppelUsage(v())}
        </p>
      </footer>
    </div>
  );
};

/** The sidebar line: one dot and a few words for every project Doppel
 *  watches, and the inbox behind it. The always-on parts (listener, the
 *  shortcut, the arrival toast) live in `DoppelRoot` at the app root, so
 *  they keep working while the sidebar is hidden; whether the inbox is open
 *  is shared through `doppelInbox`. */
export const Doppel: Component<{ project: ProjectListItem | undefined; compact?: boolean }> = (
  props,
) => {
  const open = () => doppelInbox().open;
  const slug = () => props.project?.slug;
  const view = createMemo(() => doppelView(slug()));
  const others = createMemo(() =>
    projectStore.items
      .filter((p) => p.slug !== slug() && !p.hidden)
      .flatMap((project) => {
        const v = doppelView(project.slug);
        return v ? [{ view: v, project }] : [];
      }),
  );
  const overview = createMemo(() => {
    const here = view();
    return doppelOverview([...(here ? [here] : []), ...others().map((o) => o.view)], slug());
  });

  createEffect(on(slug, () => closeDoppelInbox(), { defer: true }));
  // The anchor is going away (sidebar hidden or collapsed): an inbox left
  // open would pop up again, unasked, the next time it is shown.
  onCleanup(closeDoppelInbox);

  return (
    <Show when={props.project && view()}>
      {(v) => (
        <Popover
          open={open()}
          onOpenChange={(next) => (next ? openDoppelInbox() : closeDoppelInbox())}
          placement="right-start"
          gutter={6}
        >
          <PopoverTrigger
            as="button"
            type="button"
            class="flex w-full shrink-0 items-center gap-1.5 hover:bg-hover focus-ring"
            classList={{
              "justify-center py-1.5": props.compact,
              "border-b border-border-subtle px-2 py-1.5 text-left": !props.compact,
            }}
            title={`Doppel — ${overview().line}`}
            aria-label={`Doppel — ${overview().line}`}
            data-testid="doppel-trigger"
          >
            <DoppelDot presence={overview().presence} />
            <Show when={!props.compact}>
              <span class={SECTION_LABEL}>Doppel</span>
              <span class="min-w-0 flex-1 truncate text-[10px] text-muted-foreground">
                {overview().line}
              </span>
            </Show>
          </PopoverTrigger>
          <PopoverPortal>
            {/* `w-auto` matters: the popover primitive defaults to 18rem and
                would clip the panel. */}
            <PopoverContent class="w-auto max-w-none p-0" data-testid="doppel-popover">
              <Show
                when={v().enabled}
                fallback={
                  <div class="w-[320px] max-w-[92vw] space-y-2 p-3 text-[11px] leading-snug text-muted-foreground">
                    <p class="text-foreground">Doppel is off.</p>
                    <p>
                      Doppel is a second you for the things you do not get to: it reads what your
                      sessions finish with, checks GitHub for reviews waiting on you, failing CI,
                      security alerts, deployments and new issues, researches your dependencies
                      online, and tells you only what nobody is handling. It runs your own harness
                      on a small model and uses some of that plan.
                    </p>
                    <button
                      type="button"
                      class={TEXT_BUTTON}
                      onClick={() => void setDoppelEnabled(true)}
                    >
                      Turn on
                    </button>
                  </div>
                }
              >
                <DoppelPanel
                  view={v()}
                  project={props.project!}
                  others={others()}
                  focusComposer={doppelInbox().focusComposer}
                  initialScope={doppelInbox().scope}
                />
              </Show>
            </PopoverContent>
          </PopoverPortal>
        </Popover>
      )}
    </Show>
  );
};

export default Doppel;
