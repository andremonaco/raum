/**
 * Doppel's face: the x² in the top row, and the one way in.
 *
 * It speaks for every project Doppel watches. Its mood is Doppel's real
 * state: asleep when off or paused, perked up while something is new for
 * you, calm when all is clear, and while it works the posture of what it is
 * doing (reading glasses while it studies a project, a magnifier while it
 * researches, a slow scan while it checks the watches, looking around for a
 * look). Something new wins here, so the count reads. It perks when
 * something urgent arrives, cheers when something was handled and points an
 * agent off when it starts a fix (`doppelReact`). Next to it, the number of
 * new things, the one coloured mark Doppel puts in the chrome.
 *
 * Clicking it opens the glance: the figure doing what Doppel is doing (even
 * with something new waiting) with that said under it, one status line, the
 * single most important open card with its one recommended action, the last
 * "while you were away" briefing, and "Open inbox". The inbox
 * (`doppel-inbox.tsx`) opens in the same popover, from there, from the
 * `open-doppel` shortcut or from a toast. The always-on parts (listener,
 * shortcut, toasts, briefing, first look) live in `DoppelRoot`.
 */

import { Description, Title } from "@kobalte/core/popover";
import {
  type Component,
  For,
  Match,
  Show,
  Suspense,
  Switch,
  createEffect,
  createMemo,
  createSignal,
  lazy,
  on,
  onCleanup,
  onMount,
} from "solid-js";

import {
  DOPPEL_KIND_LABEL,
  type DoppelActivityAt,
  type DoppelPresence,
  type DoppelView,
  closeDoppelInbox,
  doppelActionStarted,
  doppelActions,
  doppelActivityPhrase,
  doppelBriefing,
  doppelBriefingSummary,
  doppelConsentRequests,
  doppelInbox,
  doppelMood,
  doppelOverview,
  doppelReceipt,
  doppelRecommendation,
  doppelStage,
  doppelTopCard,
  doppelView,
  markDoppelSeen,
  openDoppelGlance,
  openDoppelInbox,
  setDoppelEnabled,
} from "../lib/doppel";
import { type ProjectListItem, activeProjectSlug, projectStore } from "../stores/projectStore";
import { DoppelFigure } from "./doppel-figure";
import {
  DOPPEL_SECTION_LABEL,
  DOPPEL_TEXT_BUTTON,
  DoppelActionButton,
  DoppelBriefingView,
  DoppelElapsed,
  DoppelIntro,
  DoppelPreviewTag,
  doppelTry,
} from "./doppel-parts";
import { Popover, PopoverContent, PopoverPortal, PopoverTrigger } from "./ui/popover";

const DoppelPanel = lazy(() =>
  import("./doppel-inbox").then((module) => ({ default: module.DoppelPanel })),
);

interface Watched {
  view: DoppelView;
  project: ProjectListItem;
}

/** Every project Doppel speaks for: the visible ones, and the active one even
 *  when it is hidden. Only those whose view has loaded. */
function watchedProjects(): Watched[] {
  const active = activeProjectSlug();
  return projectStore.items
    .filter((p) => !p.hidden || p.slug === active)
    .flatMap((project) => {
      const view = doppelView(project.slug);
      return view ? [{ view, project }] : [];
    });
}

/** What Doppel is, for someone who has it switched off. */
const DoppelOff: Component = () => {
  // Turning on writes config.toml, which can refuse (an unparsable file).
  const [error, setError] = createSignal<string | null>(null);
  const turnOn = () => {
    setError(null);
    void setDoppelEnabled(true).catch((e: unknown) =>
      setError(typeof e === "string" ? e : "that did not work — see the raum log"),
    );
  };
  return (
    <div
      class="w-[320px] max-w-[92vw] space-y-2 p-3 text-[11px] leading-snug text-muted-foreground"
      data-testid="doppel-off"
    >
      <div class="flex items-center gap-1.5">
        <Title class="text-sm font-semibold text-foreground">Doppel is off.</Title>
        <DoppelPreviewTag />
      </div>
      <Description>
        Doppel is a second you for the things you do not get to: it reads what your sessions finish
        with, checks GitHub for reviews waiting on you, failing CI, security alerts, deployments and
        new issues, researches your dependencies online, and tells you only what nobody is handling.
        It runs your own harness on a small model and uses some of that plan.
      </Description>
      <button type="button" class={DOPPEL_TEXT_BUTTON} onClick={turnOn}>
        Turn on
      </button>
      <Show when={error()}>
        {(text) => (
          <p class="text-foreground" role="status" data-testid="doppel-off-error">
            Could not turn it on: {text()}
          </p>
        )}
      </Show>
    </div>
  );
};

/**
 * The glance: what Doppel would say if you asked "anything?". What it is
 * doing right now, under the figure doing it; the status line (`line`, which
 * then leaves that out); the one card that matters most with its one
 * recommended action (the same action the inbox and toasts run); the last
 * briefing; and the inbox.
 */
export const DoppelGlance: Component<{
  watched: Watched[];
  activeSlug: string | undefined;
  presence: DoppelPresence;
  line: string;
  /** The one thing Doppel is doing across projects, if anything. */
  activity?: DoppelActivityAt | null;
}> = (p) => {
  const [now, setNow] = createSignal(Date.now());
  const [hint, setHint] = createSignal<string | null>(null);
  const [briefingOpen, setBriefingOpen] = createSignal(false);
  onMount(() => {
    const timer = setInterval(() => setNow(Date.now()), 30_000);
    onCleanup(() => clearInterval(timer));
  });

  const views = () => p.watched.map((w) => w.view);
  const top = createMemo(() => doppelTopCard(views(), p.activeSlug));
  const topProject = () =>
    p.watched.find((w) => w.project.slug === top()?.view.projectSlug)?.project;
  const action = createMemo(() => {
    const t = top();
    return t ? doppelActions(t.item, t.view).primary : null;
  });
  const receipt = createMemo(() =>
    doppelReceipt(
      views().filter((v) => v.enabled && !v.paused),
      now(),
    ),
  );
  const hasActive = () => p.watched.some((w) => w.project.slug === p.activeSlug);
  // What the repository asks to run blocks until answered, so it is said first.
  const waiting = createMemo(() =>
    p.watched
      .filter((w) => w.view.enabled)
      .flatMap((w) => doppelConsentRequests(w.view).map((source) => ({ source, ...w }))),
  );

  // Showing the card is seeing it, as in the inbox: its project counts as seen.
  createEffect(
    on(
      () => (top() ? `${top()!.view.projectSlug}:${top()!.item.id}` : null),
      (key) => {
        const t = top();
        if (key && t && t.view.unseen > 0)
          doppelTry(markDoppelSeen(t.view.projectSlug, [t.item.id]));
      },
    ),
  );

  const openInbox = () =>
    openDoppelInbox({
      scope: top() && top()!.view.projectSlug !== p.activeSlug ? "all" : "project",
    });
  // Work in another project is said with that project's name.
  const activityProject = () => {
    const slug = p.activity?.projectSlug;
    return slug && slug !== p.activeSlug && p.watched.length > 1
      ? p.watched.find((w) => w.project.slug === slug)?.project.name
      : undefined;
  };

  return (
    <div class="w-72 max-w-[calc(100vw-16px)]" data-testid="doppel-glance">
      <div class="border-b border-border-subtle bg-canvas">
        <div
          class="grid h-24 place-items-center overflow-hidden text-foreground"
          aria-hidden="true"
        >
          <DoppelFigure
            class="w-[5.5rem]"
            depth={4}
            stage
            mood={doppelMood(p.presence, p.activity ?? null, { activityFirst: true })}
            reacts
          />
        </div>
        <Show when={p.activity}>
          {(a) => (
            <p
              class="-mt-1 truncate px-3 pb-1.5 text-center font-mono text-[10px] leading-snug text-muted-foreground"
              data-testid="doppel-activity"
            >
              <Show when={activityProject()}>{(name) => <>{name()} · </>}</Show>
              {doppelActivityPhrase(a())}
              <Show when={a().startedAtMs > 0}>
                {" · "}
                <DoppelElapsed since={a().startedAtMs} />
              </Show>
            </p>
          )}
        </Show>
      </div>

      <div class="space-y-2 p-3">
        <div>
          <div class="flex items-center gap-1.5">
            <Title class="text-sm font-semibold text-foreground">Doppel</Title>
            <DoppelPreviewTag />
          </div>
          <Description
            class="mt-0.5 text-xs text-muted-foreground"
            aria-live="polite"
            data-testid="doppel-status"
          >
            {p.line}
          </Description>
        </div>

        <DoppelIntro slug={hasActive() ? p.activeSlug : undefined} />

        <Show when={waiting().length > 0}>
          <div class="rounded bg-surface-sunken px-2 py-1.5" data-testid="doppel-glance-consent">
            <p class="text-[11px] leading-snug text-foreground">
              {waiting().length === 1
                ? `The repository asks Doppel to run “${waiting()[0]!.source.label}”.`
                : `The repository asks Doppel to run ${waiting().length} watches and routines.`}
            </p>
            <p class="text-[10px] text-muted-foreground">
              <Show when={p.watched.length > 1}>{waiting()[0]!.project.name} · </Show>
              Nothing runs until you allow it.
            </p>
            <button
              type="button"
              class={`mt-1 ${DOPPEL_TEXT_BUTTON}`}
              data-testid="doppel-glance-review"
              onClick={() =>
                openDoppelInbox({
                  scope: waiting().every((w) => w.project.slug === p.activeSlug)
                    ? "project"
                    : "all",
                })
              }
            >
              Review
            </button>
          </div>
        </Show>

        <Show
          when={top()}
          fallback={
            <Show when={p.watched.length > 0}>
              <p
                class="text-[10px] leading-snug text-muted-foreground"
                data-testid="doppel-glance-clear"
              >
                {receipt().line}
                <Show when={receipt().blind}>
                  {(line) => <span class="block text-foreground-dim">{line()}</span>}
                </Show>
              </p>
            </Show>
          }
        >
          {(t) => (
            <div class="rounded bg-surface-sunken px-2 py-1.5" data-testid="doppel-top-card">
              <p class={`truncate ${DOPPEL_SECTION_LABEL}`}>
                <Show when={p.watched.length > 1}>{topProject()?.name} · </Show>
                {doppelStage(t().item)} · {DOPPEL_KIND_LABEL[t().item.kind]}
                <Show when={t().others > 0}> · +{t().others} more</Show>
              </p>
              <p
                class="line-clamp-2 text-[11px] leading-snug text-foreground"
                title={t().item.title}
              >
                {t().item.title}
              </p>
              <Show when={doppelRecommendation(t().item, t().view)}>
                {(line) => <p class="text-[10px] text-muted-foreground">{line()}</p>}
              </Show>
              <Show when={action()}>
                {(a) => (
                  <div class="mt-1">
                    <DoppelActionButton
                      action={a()}
                      item={t().item}
                      view={t().view}
                      rootPath={topProject()?.rootPath}
                      primary
                      testId="doppel-glance-action"
                      onStart={(ran) =>
                        setHint(ran === "fix" ? "Creating a worktree for the fix…" : null)
                      }
                      onDone={(error, ran) => {
                        // A session opened in front of you: get out of its way.
                        if (!error && ran === "start") closeDoppelInbox();
                        else setHint(error ?? doppelActionStarted(ran));
                      }}
                    />
                  </div>
                )}
              </Show>
            </div>
          )}
        </Show>

        <Show when={doppelBriefing()}>
          {(b) => (
            <div data-testid="doppel-glance-briefing">
              <button
                type="button"
                class="w-full text-left text-[10px] leading-snug text-muted-foreground hover:text-foreground focus-ring"
                aria-expanded={briefingOpen()}
                onClick={() => setBriefingOpen((o) => !o)}
              >
                {doppelBriefingSummary(b())}
                <span class="text-foreground-dim"> · {briefingOpen() ? "less" : "details"}</span>
              </button>
              <Show when={briefingOpen()}>
                <div class="mt-1">
                  <DoppelBriefingView briefing={b()} onAction={setHint} />
                </div>
              </Show>
            </div>
          )}
        </Show>

        <Show when={hint()}>
          {(text) => (
            <p
              class="text-[10px] leading-snug text-foreground"
              role="status"
              data-testid="doppel-hint"
            >
              {text()}
            </p>
          )}
        </Show>

        <Show
          when={hasActive()}
          fallback={
            <Show when={p.watched.length === 0}>
              <p class="text-[10px] text-muted-foreground">
                Add a project and Doppel starts watching it.
              </p>
            </Show>
          }
        >
          <button
            type="button"
            class={DOPPEL_TEXT_BUTTON}
            data-testid="doppel-open-inbox"
            onClick={openInbox}
          >
            Open inbox
          </button>
        </Show>
      </div>
    </div>
  );
};

interface DoppelAction {
  label: string;
  onSelect: () => void;
}

const InboxLoading: Component = () => (
  <div class="p-3 text-xs text-muted-foreground" role="status" data-testid="doppel-inbox-loading">
    Loading inbox…
  </div>
);

export const Doppel: Component<{ actions?: readonly DoppelAction[] }> = (props) => {
  const watched = createMemo(watchedProjects);
  const active = createMemo(() => watched().find((w) => w.project.slug === activeProjectSlug()));
  // What the inbox shows. It keeps the last project it had, so the panel's
  // own late work (a seen-mark flushed after it closed) never reads nothing.
  const inboxOf = createMemo<Watched | undefined>((last) => active() ?? last);
  // The project the inbox may show: only the active one. Until its view has
  // arrived (a project just switched to) the inbox says it is loading instead
  // of showing the one before. Keyed by slug, so another project always gets
  // a fresh panel, while the panel's props keep reading `inboxOf()`, which is
  // never empty once set, as the panel is torn down.
  // Opened on every project (a toast or banner about another one), the inbox
  // shows the last project it had while the active one has no view: that
  // view may never arrive (`doppel_get` answered nothing), and "Loading" would
  // then never end.
  const inboxSlug = () => {
    const w = inboxOf();
    if (!w) return undefined;
    if (w.project.slug === activeProjectSlug()) return w.project.slug;
    return doppelInbox().scope === "all" && !active() ? w.project.slug : undefined;
  };
  const overview = createMemo(() => {
    const list = watched();
    return list.length > 0
      ? doppelOverview(
          list.map((w) => w.view),
          activeProjectSlug(),
        )
      : null;
  });
  const presence = (): DoppelPresence => overview()?.presence ?? "idle";
  const line = () => overview()?.line ?? "nothing to watch yet";
  const activity = () => overview()?.activity ?? null;
  // The glance says what Doppel is doing under its figure, so its status
  // line leaves that out. Only worked out while the glance is showing.
  const glanceLine = () => {
    const list = watched();
    return list.length > 0
      ? doppelOverview(
          list.map((w) => w.view),
          activeProjectSlug(),
          { activityApart: true },
        ).line
      : line();
  };
  const unseen = () => overview()?.unseen ?? 0;
  // The count is said once: the status line often says it already.
  const label = () => {
    const n = unseen();
    const said = /\bnew\b/.test(line());
    return `Doppel: ${line()}${n > 0 && !said ? ` (${n} new)` : ""}`;
  };
  const allOff = () => watched().length > 0 && watched().every((w) => !w.view.enabled);
  const mode = () => doppelInbox().mode;

  // The popover is about the active project; switching projects closes it.
  createEffect(on(activeProjectSlug, () => closeDoppelInbox(), { defer: true }));
  onCleanup(closeDoppelInbox);
  // The inbox is its own chunk; start loading it as soon as the popover
  // opens, so "Open inbox" from the glance does not wait on it.
  createEffect(() => {
    if (doppelInbox().open) void DoppelPanel.preload().catch(() => undefined);
  });

  return (
    <Popover
      open={doppelInbox().open}
      onOpenChange={(next) => (next ? openDoppelGlance() : closeDoppelInbox())}
      placement="bottom-end"
      gutter={8}
    >
      <PopoverTrigger
        as="button"
        type="button"
        aria-label={label()}
        title={label()}
        class="focus-ring inline-flex h-7 shrink-0 items-center gap-1 rounded-md px-1 hover:bg-hover hover:text-foreground data-[expanded]:bg-selected data-[expanded]:text-foreground"
        classList={{
          "text-foreground-dim": presence() === "off",
          "text-foreground": presence() === "attention",
          "text-foreground-subtle": presence() !== "off" && presence() !== "attention",
        }}
        data-testid="doppel-trigger"
        data-presence={presence()}
      >
        <DoppelFigure
          class="pointer-events-none size-5"
          mood={doppelMood(presence(), activity())}
          reacts
        />
        <Show when={unseen() > 0}>
          <span
            class="font-mono text-[10px] leading-none tabular-nums text-info"
            data-testid="doppel-unseen"
          >
            {unseen()}
          </span>
        </Show>
      </PopoverTrigger>
      <PopoverPortal>
        {/* `w-auto` matters: the popover primitive defaults to 18rem and
            would clip the inbox. */}
        <PopoverContent
          class="w-auto max-w-none p-0"
          data-testid="doppel-popover"
          data-mode={allOff() ? "off" : mode()}
        >
          <Switch
            fallback={
              <DoppelGlance
                watched={watched()}
                activeSlug={activeProjectSlug()}
                presence={presence()}
                line={glanceLine()}
                activity={activity()}
              />
            }
          >
            <Match when={allOff()}>
              <DoppelOff />
            </Match>
            <Match when={mode() === "inbox" && activeProjectSlug()}>
              <Show when={inboxSlug()} keyed fallback={<InboxLoading />}>
                {(_slug) => (
                  <Suspense fallback={<InboxLoading />}>
                    <DoppelPanel
                      view={inboxOf()!.view}
                      project={inboxOf()!.project}
                      others={watched().filter((w) => w.project.slug !== inboxOf()!.project.slug)}
                      focusComposer={doppelInbox().focusComposer}
                      initialScope={doppelInbox().scope}
                    />
                  </Suspense>
                )}
              </Show>
            </Match>
          </Switch>
          <Show when={props.actions?.length}>
            <div class="flex flex-wrap gap-2 border-t border-border-subtle px-3 py-2">
              <For each={props.actions}>
                {(action) => (
                  <button
                    type="button"
                    class={DOPPEL_TEXT_BUTTON}
                    onClick={() => {
                      closeDoppelInbox();
                      action.onSelect();
                    }}
                  >
                    {action.label}
                  </button>
                )}
              </For>
            </div>
          </Show>
        </PopoverContent>
      </PopoverPortal>
    </Popover>
  );
};

export default Doppel;
