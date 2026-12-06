/**
 * Pieces every doppel surface shares, so the chat, the toasts, Settings and
 * onboarding never disagree: a card's action button (what it does, what it
 * costs, running it), how long something has been running,
 * the "Preview" tag, the usage disclaimer, and the "while you were away"
 * briefing.
 */

import { type Component, For, Show, createSignal, onCleanup } from "solid-js";
import { openUrl } from "@tauri-apps/plugin-opener";

import {
  DOPPEL_ACTION_COST,
  DOPPEL_ACTION_LABEL,
  type DoppelAction,
  type DoppelBriefing,
  type DoppelItem,
  type DoppelView,
  doppelActionNote,
  doppelActionTitle,
  doppelActions,
  doppelBriefingLines,
  doppelBriefingOpen,
  doppelBriefingWins,
  doppelElapsed,
  DOPPEL_USAGE_DISCLAIMER,
  doppelView,
  performDoppelAction,
} from "../lib/doppel";
import { projectBySlug } from "../stores/projectStore";

/** The chip buttons doppel's surfaces use. */
export const DOPPEL_TEXT_BUTTON =
  "rounded-md bg-selected px-2 py-1 text-xs text-foreground hover:bg-hover focus-ring disabled:cursor-not-allowed disabled:opacity-50";
export const DOPPEL_QUIET_BUTTON =
  "shrink-0 rounded-md px-1.5 py-0.5 text-xs text-muted-foreground hover:bg-hover hover:text-foreground focus-ring disabled:cursor-not-allowed disabled:opacity-50";
const SECONDARY_BUTTON =
  "shrink-0 rounded-md px-1.5 py-1 text-xs text-muted-foreground hover:bg-hover hover:text-foreground focus-ring disabled:cursor-not-allowed disabled:opacity-50";
const SOLID_BUTTON =
  "focus-ring rounded-md bg-foreground px-2.5 py-1.5 text-[11px] leading-none font-medium text-background hover:opacity-90 disabled:opacity-40";
export const DOPPEL_SECTION_LABEL =
  "font-mono text-[9px] uppercase tracking-wide text-muted-foreground";

/** The ⋯ of a quiet menu beside a message or a row. */
export const DoppelMoreGlyph: Component<{ class?: string }> = (p) => (
  <svg viewBox="0 0 24 24" class={p.class ?? "size-4"} fill="currentColor" aria-hidden="true">
    <circle cx="5" cy="12" r="1.8" />
    <circle cx="12" cy="12" r="1.8" />
    <circle cx="19" cy="12" r="1.8" />
  </svg>
);

/** Why a backend call failed, in words. */
export const doppelReason = (e: unknown): string =>
  typeof e === "string" ? e : e instanceof Error ? e.message : "see the raum log";

/**
 * Run a call nothing waits on. A failure is never left unhandled: with
 * `onFail` (a user's click) it is said as "Could not <what>: <why>", without
 * (bookkeeping such as a seen-mark) it is dropped, the next refresh shows
 * the truth.
 */
export function doppelTry(
  call: Promise<unknown>,
  what?: string,
  onFail?: (text: string) => void,
): void {
  void call.catch((e: unknown) => {
    if (onFail && what) onFail(`Could not ${what}: ${doppelReason(e)}`);
  });
}

/** A small switch, for the lists in Settings. */
export const DoppelToggle: Component<{
  label: string;
  on: boolean;
  onChange: (on: boolean) => void;
}> = (p) => (
  <button
    type="button"
    role="switch"
    aria-checked={p.on}
    aria-label={p.label}
    class="flex h-4 w-7 shrink-0 items-center rounded-full px-0.5 transition-colors focus-ring"
    classList={{ "bg-muted-foreground": p.on, "bg-selected": !p.on }}
    onClick={() => p.onChange(!p.on)}
  >
    <span
      class="size-3 rounded-full bg-background transition-transform"
      classList={{ "translate-x-3": p.on }}
    />
  </button>
);

/**
 * One of a card's actions. The recommended one (`primary`) says what it
 * costs; the others stay quiet. Running it goes through
 * `performDoppelAction`, the same path from every surface. `solid` on a
 * toast, `chip` inside a briefing.
 */
export const DoppelActionButton: Component<{
  action: DoppelAction;
  item: DoppelItem;
  view: DoppelView;
  rootPath: string | undefined;
  primary?: boolean;
  tone?: "chip" | "solid";
  /** Held by the caller, e.g. while another action of the same card runs. */
  disabled?: boolean;
  /** What to say instead of the action's name (e.g. "Investigating…"). */
  label?: string | null;
  /** Both get the action that ran: the card may be gone by the time it is done. */
  onStart?: (action: DoppelAction) => void;
  onDone?: (error: string | null, action: DoppelAction) => void;
  testId?: string;
}> = (p) => {
  const [busy, setBusy] = createSignal(false);
  const run = async () => {
    if (busy() || p.disabled) return;
    // Read everything now: the card is often claimed (and this button gone)
    // before the action returns.
    const action = p.action;
    const args = { slug: p.view.projectSlug, rootPath: p.rootPath, view: p.view, item: p.item };
    const { onStart, onDone } = p;
    setBusy(true);
    onStart?.(action);
    let error: string | null;
    try {
      error = await performDoppelAction(action, args);
    } catch (e) {
      error = e instanceof Error ? e.message : typeof e === "string" ? e : "that did not work";
    } finally {
      setBusy(false);
    }
    onDone?.(error, action);
  };
  const note = () => doppelActionNote(p.action, p.item);
  const text = () =>
    p.label ?? (busy() && p.action === "fix" ? "Starting…" : DOPPEL_ACTION_LABEL[p.action]);
  const solid = () => p.tone === "solid";
  return (
    <button
      type="button"
      class={solid() ? SOLID_BUTTON : p.primary ? DOPPEL_TEXT_BUTTON : SECONDARY_BUTTON}
      disabled={busy() || p.disabled}
      title={doppelActionTitle(p.action, p.item, p.view)}
      aria-label={p.action === "start" ? `Start a session on: ${p.item.title}` : undefined}
      data-primary={p.primary ? "true" : undefined}
      data-testid={p.testId}
      onClick={() => void run()}
    >
      {text()}
      <Show
        when={p.primary}
        fallback={
          <Show when={note()}>{(n) => <span class="text-foreground-dim"> · {n()}</span>}</Show>
        }
      >
        <span
          classList={{
            "font-normal opacity-60": solid(),
            "text-muted-foreground": !solid(),
          }}
        >
          {" · "}
          {[DOPPEL_ACTION_COST[p.action], note()].filter(Boolean).join(" · ")}
        </span>
      </Show>
    </button>
  );
};

/** The recommended action of a card that is still open in the live view, if
 *  any; `null` once it was taken up or everything is switched off. */
export function doppelLiveAction(
  slug: string,
  id: string,
): { view: DoppelView; item: DoppelItem; action: DoppelAction } | null {
  const view = doppelView(slug);
  const item = view?.items.find((i) => i.id === id);
  if (!view || !item || item.status !== "open") return null;
  const action = doppelActions(item, view).primary;
  return action ? { view, item, action } : null;
}

/** How long something has been running, counting up every second. */
export const DoppelElapsed: Component<{ since: number; class?: string; testId?: string }> = (p) => {
  const [now, setNow] = createSignal(Date.now());
  const timer = setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(timer));
  return (
    <span class={p.class} data-testid={p.testId}>
      {doppelElapsed(p.since, now())}
    </span>
  );
};

export const DoppelPreviewTag: Component = () => (
  <span
    class="shrink-0 rounded border border-border-subtle px-1 font-mono text-[9px] uppercase tracking-wide text-muted-foreground"
    title="doppel is a preview feature. It works, but its behaviour, settings and stored state may still change between releases."
    data-testid="doppel-preview"
  >
    Preview
  </span>
);

/**
 * What switching doppel on costs: it uses the plan or API credit in the
 * background, nobody knows yet how much, so watch it or set a budget. Shown
 * wherever it is switched on.
 */
export const DoppelDisclaimer: Component<{ class?: string }> = (p) => (
  <p class={p.class} role="note" data-testid="doppel-disclaimer">
    {DOPPEL_USAGE_DISCLAIMER}
  </p>
);

const projectName = (slug: string) => projectBySlug().get(slug)?.name ?? slug;

/**
 * What happened while the user was away, reward first: what it handled, what
 * is new and needs them (the most pressing with its one action), what it
 * follows under each project, what it checked and could not see, and what
 * it cost. `compact` keeps it to a few
 * lines (toasts); the chat shows it all.
 */
export const DoppelBriefingView: Component<{
  briefing: DoppelBriefing;
  compact?: boolean;
  /** Called after the user ran the action it offers. */
  onAction?: (error: string | null) => void;
}> = (p) => {
  const lines = () => doppelBriefingLines(p.briefing, projectName);
  const projects = () =>
    new Set(
      [...p.briefing.raised, ...p.briefing.handled, ...p.briefing.merged].map((x) => x.projectSlug),
    );
  const tag = (slug: string) => (projects().size > 1 ? `${projectName(slug)} · ` : "");
  const wins = () => doppelBriefingWins(p.briefing);
  const limit = () => (p.compact ? 2 : Infinity);
  const handled = () => wins().done.slice(0, limit());
  const merged = () => wins().merged.slice(0, Math.max(0, limit() - handled().length));
  const hidden = () => wins().count - handled().length - merged().length;
  const open = () => doppelBriefingOpen(p.briefing);
  const top = () => {
    for (const i of open()) {
      const live = doppelLiveAction(i.projectSlug, i.id);
      if (live) return live;
    }
    return null;
  };

  return (
    <div
      class="space-y-1 text-[12px] leading-snug text-muted-foreground"
      data-testid="doppel-briefing"
    >
      <Show when={lines().closed.length > 0}>
        <div data-testid="doppel-briefing-closed">
          <For each={lines().closed}>{(line) => <p class="text-foreground">{line}</p>}</For>
          <ul>
            <For each={p.compact ? lines().missed.slice(0, 2) : lines().missed}>
              {(line) => (
                <li class="truncate" title={line}>
                  {line}
                </li>
              )}
            </For>
            <Show when={p.compact && lines().missed.length > 2}>
              <li>and {lines().missed.length - 2} more</li>
            </Show>
          </ul>
        </div>
      </Show>
      <Show when={lines().handled}>
        {(line) => (
          <div data-testid="doppel-briefing-handled">
            <p class="text-foreground">{line()}</p>
            <ul>
              <For each={handled()}>
                {(i) => (
                  <li class="truncate" title={i.why ? `${i.title} · ${i.why}` : i.title}>
                    {tag(i.projectSlug)}
                    {i.title}
                    <Show when={i.why}>
                      <span class="text-foreground-dim"> · {i.why}</span>
                    </Show>
                  </li>
                )}
              </For>
              <For each={merged()}>
                {(pr) => (
                  <li class="truncate" title={pr.title}>
                    {tag(pr.projectSlug)}
                    <button
                      type="button"
                      class="underline decoration-dotted underline-offset-2 hover:text-foreground focus-ring"
                      title={`Open ${pr.url}`}
                      onClick={() => void openUrl(pr.url).catch(() => undefined)}
                    >
                      PR #{pr.number}
                    </button>{" "}
                    merged · {pr.title}
                  </li>
                )}
              </For>
              <Show when={hidden() > 0}>
                <li>and {hidden()} more</li>
              </Show>
            </ul>
          </div>
        )}
      </Show>
      <Show when={lines().needs}>
        {(line) => (
          <div data-testid="doppel-briefing-needs">
            <p class="text-foreground">{line()}</p>
            <ul>
              <For each={p.compact ? open().slice(0, 1) : open()}>
                {(i) => (
                  <li class="truncate" title={i.title}>
                    {tag(i.projectSlug)}
                    {i.title}
                  </li>
                )}
              </For>
            </ul>
            <Show when={top()}>
              {(t) => (
                <div class="mt-1">
                  <DoppelActionButton
                    action={t().action}
                    item={t().item}
                    view={t().view}
                    rootPath={projectBySlug().get(t().view.projectSlug)?.rootPath}
                    primary
                    testId="doppel-briefing-action"
                    onDone={(error) => p.onAction?.(error)}
                  />
                </div>
              )}
            </Show>
          </div>
        )}
      </Show>
      <For each={lines().byProject}>
        {(group) => (
          <div data-testid="doppel-briefing-duties" data-project={group.projectSlug}>
            <p class="text-foreground">{projectName(group.projectSlug)}</p>
            <ul>
              <For each={p.compact ? group.lines.slice(0, 2) : group.lines}>
                {(line) => (
                  <li class="truncate" title={line}>
                    {line}
                  </li>
                )}
              </For>
              <Show when={p.compact && group.lines.length > 2}>
                <li>and {group.lines.length - 2} more</li>
              </Show>
            </ul>
          </div>
        )}
      </For>
      <Show when={lines().quiet}>
        {(line) => (
          <p class="text-foreground" data-testid="doppel-briefing-quiet">
            {line()}
          </p>
        )}
      </Show>
      <Show when={lines().checked || lines().blind}>
        <p data-testid="doppel-briefing-checked">
          {[lines().checked, lines().blind].filter(Boolean).join(". ")}.
        </p>
      </Show>
      <Show when={lines().cost}>
        {(line) => (
          <p class="font-mono text-[10px]" data-testid="doppel-briefing-cost">
            {line()}
          </p>
        )}
      </Show>
    </div>
  );
};
