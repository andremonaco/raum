/**
 * Pieces every Doppel surface shares, so the inbox, the glance, the toasts
 * and onboarding never disagree: a card's action button (what it does, what
 * it costs, running it), the small face, how long something has been
 * running, the "Preview" tag, the one-time introduction, and the "while you
 * were away" briefing.
 */

import { type Component, For, Show, createSignal, onCleanup } from "solid-js";
import { openUrl } from "@tauri-apps/plugin-opener";

import {
  DOPPEL_ACTION_COST,
  DOPPEL_ACTION_LABEL,
  type DoppelAction,
  type DoppelActivity,
  type DoppelBriefing,
  type DoppelItem,
  type DoppelPresence,
  type DoppelView,
  doppelActionNote,
  doppelActionTitle,
  doppelActions,
  doppelBriefingLines,
  doppelBriefingOpen,
  doppelBriefingWins,
  doppelElapsed,
  doppelIntroRead,
  doppelMood,
  doppelView,
  markDoppelIntroRead,
  performDoppelAction,
  setDoppelEnabled,
  setDoppelPaused,
} from "../lib/doppel";
import { projectBySlug } from "../stores/projectStore";
import { DoppelFigure } from "./doppel-figure";

/** The chip buttons Doppel's surfaces use. */
export const DOPPEL_TEXT_BUTTON =
  "rounded bg-selected px-1.5 py-0.5 text-[10px] text-foreground hover:bg-hover focus-ring disabled:cursor-not-allowed disabled:opacity-50";
export const DOPPEL_QUIET_BUTTON =
  "shrink-0 rounded px-1 text-[10px] text-muted-foreground hover:bg-hover hover:text-foreground focus-ring";
const SECONDARY_BUTTON =
  "shrink-0 rounded px-1 py-0.5 text-[10px] text-muted-foreground hover:bg-hover hover:text-foreground focus-ring disabled:cursor-not-allowed disabled:opacity-50";
const SOLID_BUTTON =
  "focus-ring rounded-md bg-foreground px-2.5 py-1.5 text-[11px] leading-none font-medium text-background hover:opacity-90 disabled:opacity-40";
export const DOPPEL_SECTION_LABEL =
  "font-mono text-[9px] uppercase tracking-wide text-muted-foreground";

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

/** A small switch, for the inbox's lists. */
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

/**
 * One of a card's actions. The recommended one (`primary`) says what it
 * costs; the others stay quiet. Running it goes through
 * `performDoppelAction`, the same path from every surface. `chip` in the
 * inbox and the glance, `solid` on a toast.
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
        <span classList={{ "font-normal opacity-60": solid(), "text-muted-foreground": !solid() }}>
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

/**
 * The small face that stands where a status dot would: one still pose per
 * presence (asleep when off or paused, looking up while it thinks, perked up
 * when something is new), or, given `activity`, the pose of what Doppel is
 * doing — that wins over something new here, since the status line next to
 * it says both. Off is also dimmer, so it never relies on the pose alone.
 */
export const DoppelFace: Component<{
  presence: DoppelPresence;
  activity?: Pick<DoppelActivity, "kind"> | null;
  class?: string;
}> = (p) => (
  <span
    class="inline-flex shrink-0"
    classList={{
      "text-foreground-dim": p.presence === "off",
      "opacity-60": p.presence === "paused",
    }}
    data-testid="doppel-face"
    data-presence={p.presence}
    aria-hidden="true"
  >
    <DoppelFigure
      class={p.class ?? "size-3.5"}
      mood={doppelMood(p.presence, p.activity ?? null, { activityFirst: true })}
      still
    />
  </span>
);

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
    title="Doppel is a preview feature. It works, but its behaviour, settings and stored state may still change between releases."
    data-testid="doppel-preview"
  >
    Preview
  </span>
);

/**
 * What Doppel is, said once to someone who never saw the onboarding step,
 * with the ways out next to it. Shown in the glance and the inbox until it
 * is read in either.
 */
export const DoppelIntro: Component<{ slug: string | undefined }> = (p) => {
  // Switching off writes config.toml, which can refuse (an unparsable file).
  const [error, setError] = createSignal<string | null>(null);
  const attempt = (call: () => Promise<unknown>) => {
    setError(null);
    void call().catch((e: unknown) =>
      setError(typeof e === "string" ? e : "that did not work — see the raum log"),
    );
  };
  return (
    <Show when={!doppelIntroRead()}>
      <div
        class="mb-1 space-y-1 rounded bg-surface-sunken px-1.5 py-1.5 text-[10px] leading-snug text-muted-foreground"
        data-testid="doppel-intro"
      >
        <p class="text-foreground">Doppel is on. It is a preview: expect it to change.</p>
        <p>
          In the background it reads what your sessions finish with and which commands they ran,
          checks GitHub through your <code>gh</code> login, and looks up your dependencies online.
          It runs your own harness on a small model, so it uses some of that plan; today's use is
          shown at the bottom of its inbox. Anything that changes code, runs a command against your
          infrastructure or uses a stronger model waits for your click.
        </p>
        <div class="flex gap-1">
          <button type="button" class={DOPPEL_TEXT_BUTTON} onClick={markDoppelIntroRead}>
            Got it
          </button>
          <Show when={p.slug}>
            {(slug) => (
              <button
                type="button"
                class={DOPPEL_QUIET_BUTTON}
                onClick={() => attempt(() => setDoppelPaused(slug(), true))}
              >
                Pause for this project
              </button>
            )}
          </Show>
          <button
            type="button"
            class={DOPPEL_QUIET_BUTTON}
            onClick={() => attempt(() => setDoppelEnabled(false))}
          >
            Turn it off
          </button>
        </div>
        <Show when={error()}>
          {(text) => (
            <p class="text-foreground" role="status" data-testid="doppel-intro-error">
              Could not change that: {text()}
            </p>
          )}
        </Show>
      </div>
    </Show>
  );
};

const projectName = (slug: string) => projectBySlug().get(slug)?.name ?? slug;

/**
 * What happened while the user was away, reward first: what it handled, what
 * is new and needs them (the most pressing with its one action), what it
 * checked and could not see, and what it cost. `compact` keeps it to a few
 * lines (toasts); the inbox and the glance show it all.
 */
export const DoppelBriefingView: Component<{
  briefing: DoppelBriefing;
  compact?: boolean;
  /** Called after the user ran the action it offers. */
  onAction?: (error: string | null) => void;
}> = (p) => {
  const lines = () => doppelBriefingLines(p.briefing);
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
      class="space-y-1 text-[10px] leading-snug text-muted-foreground"
      data-testid="doppel-briefing"
    >
      <Show when={lines().handled}>
        {(line) => (
          <div data-testid="doppel-briefing-handled">
            <p class="text-[11px] text-foreground">{line()}</p>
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
            <p class="text-[11px] text-foreground">{line()}</p>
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
      <Show when={lines().quiet}>
        {(line) => (
          <p class="text-[11px] text-foreground" data-testid="doppel-briefing-quiet">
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
          <p class="font-mono text-[9px]" data-testid="doppel-briefing-cost">
            {line()}
          </p>
        )}
      </Show>
    </div>
  );
};
