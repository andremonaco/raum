/**
 * doppel's face: the x² in the top row, and the one way in.
 *
 * It speaks for every project doppel watches. Its mood is doppel's real
 * state: asleep when off or paused, perked up while something is new for
 * you, calm when all is clear, and while it works the posture of what it is
 * doing (reading glasses while it studies a project, a magnifier while it
 * researches, a slow scan while it checks the watches, looking around for a
 * look). Something new wins here, so the count reads. It perks when
 * something urgent arrives, cheers when something was handled and points an
 * agent off when it starts a fix (`doppelReact`). Next to it, the number of
 * new things, the one coloured mark doppel puts in the chrome.
 *
 * Clicking it opens the chat (`doppel-chat.tsx`), as do the `open-doppel`
 * shortcut and the toasts; a press anywhere outside it closes it, in a
 * terminal too. Switched off, the popover says what doppel is
 * and what switching it on costs. The always-on parts (listener, shortcut,
 * toasts, briefing, first look) live in `DoppelRoot`.
 */

import { Description, Title } from "@kobalte/core/popover";
import {
  type Component,
  For,
  Show,
  Suspense,
  createEffect,
  createMemo,
  createSignal,
  lazy,
  on,
  onCleanup,
} from "solid-js";

import {
  type DoppelPresence,
  type DoppelView,
  closeDoppelInbox,
  doppelInbox,
  doppelMood,
  doppelOverview,
  doppelView,
  openDoppelInbox,
  setDoppelEnabled,
} from "../lib/doppel";
import { onGridPress } from "../lib/gridPress";
import { openSettingsSection } from "../lib/settingsNav";
import { type ProjectListItem, activeProjectSlug, projectStore } from "../stores/projectStore";
import { DoppelFigure } from "./doppel-figure";
import { DOPPEL_TEXT_BUTTON, DoppelDisclaimer, DoppelPreviewTag } from "./doppel-parts";
import { Popover, PopoverContent, PopoverPortal, PopoverTrigger } from "./ui/popover";

const DoppelChat = lazy(() =>
  import("./doppel-chat").then((module) => ({ default: module.DoppelChat })),
);

interface Watched {
  view: DoppelView;
  project: ProjectListItem;
}

/** Every project doppel speaks for: the visible ones, and the active one even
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

interface DoppelAction {
  label: string;
  onSelect: () => void;
}

/** The app's own handles, for a popover that has no chat to hang them on. */
const AppActions: Component<{ actions?: readonly DoppelAction[] }> = (p) => (
  <Show when={p.actions?.length}>
    <div class="flex flex-wrap gap-2 border-t border-border-subtle px-3 py-2">
      <For each={p.actions}>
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
);

/** What doppel is and what it costs, for someone who has it switched off. */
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
      class="doppel-chat w-[340px] max-w-[92vw] space-y-2.5 p-4 text-[12px] leading-snug text-muted-foreground"
      data-testid="doppel-off"
    >
      <div class="flex items-center gap-1.5">
        <Title class="text-sm font-semibold text-foreground">doppel is off.</Title>
        <DoppelPreviewTag />
      </div>
      <Description>
        doppel is a second you for the things you do not get to: it reads what your sessions finish
        with, checks GitHub for reviews waiting on you, failing CI, security alerts, deployments and
        new issues, researches your dependencies online, and tells you only what nobody is handling.
      </Description>
      <DoppelDisclaimer class="rounded-lg bg-surface-sunken px-2.5 py-2 text-foreground" />
      <div class="flex gap-1.5">
        <button type="button" class="doppel-chip focus-ring" data-primary="" onClick={turnOn}>
          Turn on
        </button>
        <button
          type="button"
          class="doppel-chip focus-ring"
          onClick={() => {
            closeDoppelInbox();
            openSettingsSection("doppel");
          }}
        >
          Set a budget first
        </button>
      </div>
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

const ChatLoading: Component = () => (
  <div class="p-3 text-xs text-muted-foreground" role="status" data-testid="doppel-chat-loading">
    Loading…
  </div>
);

/** Nothing to talk about yet: no project, or the active one is not watched. */
const NothingWatched: Component = () => (
  <div class="w-72 max-w-[92vw] p-4 text-[12px] text-muted-foreground" data-testid="doppel-nothing">
    <Title class="text-sm font-semibold text-foreground">doppel</Title>
    <Description class="mt-1">
      Nothing for this project yet. Add or open a project and doppel starts watching it.
    </Description>
  </div>
);

export const Doppel: Component<{ actions?: readonly DoppelAction[] }> = (props) => {
  const watched = createMemo(watchedProjects);
  const active = createMemo(() => watched().find((w) => w.project.slug === activeProjectSlug()));
  // What the chat shows. It keeps the last project it had, so the chat's
  // own late work (a seen-mark flushed after it closed) never reads nothing.
  const inboxOf = createMemo<Watched | undefined>((last) => active() ?? last);
  // Keyed by the active project, so switching gets a fresh chat, while the
  // chat's props keep reading `inboxOf()`, which is never empty once set.
  const inboxSlug = () => inboxOf()?.project.slug;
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
  const unseen = () => overview()?.unseen ?? 0;
  // The count is said once: the status line often says it already.
  const label = () => {
    const n = unseen();
    const said = /\bnew\b/.test(line());
    return `doppel: ${line()}${n > 0 && !said ? ` (${n} new)` : ""}`;
  };
  const allOff = () => watched().length > 0 && watched().every((w) => !w.view.enabled);

  // The popover is about the active project; switching projects closes it.
  createEffect(on(activeProjectSlug, () => closeDoppelInbox(), { defer: true }));
  onCleanup(closeDoppelInbox);
  // A press anywhere outside closes it. The popover sees those on web UI; a
  // press in a terminal goes to the native grid and arrives here.
  onCleanup(onGridPress(closeDoppelInbox));

  return (
    <Popover
      open={doppelInbox().open}
      onOpenChange={(next) => (next ? openDoppelInbox() : closeDoppelInbox())}
      placement="bottom-end"
      gutter={8}
    >
      <PopoverTrigger
        as="button"
        type="button"
        aria-label={label()}
        title={label()}
        class="focus-ring inline-flex h-7 shrink-0 items-center gap-0.5 rounded-md px-1 hover:bg-hover hover:text-foreground data-[expanded]:bg-selected data-[expanded]:text-foreground"
        classList={{
          "text-foreground-dim": presence() === "off",
          "text-foreground": presence() === "attention",
          "text-foreground-subtle": presence() !== "off" && presence() !== "attention",
        }}
        data-testid="doppel-trigger"
        data-presence={presence()}
      >
        {/* The x is the lower 14px of the 20px mark (the cap takes the rest).
            Lifted 3px, the x sits on the row's middle line at the height of
            the icons beside it, and the cap stands above that line. */}
        <DoppelFigure
          class="pointer-events-none size-5 -translate-y-[3px]"
          mood={doppelMood(presence(), activity())}
          reacts
        />
        {/* The count is as tall as the x and level with it, tucked under the
            cap. The digit is centred on its cap height, not on its line box. */}
        <Show when={unseen() > 0}>
          <span
            class="inline-flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-info/15 px-1 font-mono text-[9px] font-medium tabular-nums text-info"
            data-testid="doppel-unseen"
          >
            <span class="[text-box:trim-both_cap_alphabetic]">{unseen()}</span>
          </span>
        </Show>
      </PopoverTrigger>
      <PopoverPortal>
        {/* `w-auto` matters: the popover primitive defaults to 18rem and
            would clip the chat. It hangs over the terminals, so it fades
            without scaling or sliding (`.overlay-fade-only`). */}
        <PopoverContent
          class="overlay-fade-only w-auto max-w-none p-0"
          data-testid="doppel-popover"
          data-mode={allOff() ? "off" : "chat"}
        >
          <Show
            when={!allOff()}
            fallback={
              <>
                <DoppelOff />
                <AppActions actions={props.actions} />
              </>
            }
          >
            <Show
              when={active() && inboxOf()}
              fallback={
                <>
                  <NothingWatched />
                  <AppActions actions={props.actions} />
                </>
              }
            >
              <Show when={inboxSlug()} keyed fallback={<ChatLoading />}>
                {(_slug) => (
                  <Suspense fallback={<ChatLoading />}>
                    <DoppelChat
                      view={inboxOf()!.view}
                      project={inboxOf()!.project}
                      others={watched().filter((w) => w.project.slug !== inboxOf()!.project.slug)}
                      focusComposer={doppelInbox().focusComposer}
                    />
                  </Suspense>
                )}
              </Show>
            </Show>
          </Show>
        </PopoverContent>
      </PopoverPortal>
    </Popover>
  );
};

export default Doppel;
