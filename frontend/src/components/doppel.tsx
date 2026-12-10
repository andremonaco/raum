/**
 * doppel's face and its space.
 *
 * The face is the x² at the head of the top row, right after the divider and
 * before the project tabs: doppel's tab. It speaks for every project doppel
 * watches. Its mood is doppel's real state: asleep when off or paused,
 * perked up while something is new for you, calm when all is clear, and
 * while it works the posture of what it is doing (reading glasses while it
 * studies a project, a magnifier while it researches, a slow scan while it
 * checks the watches, looking around for a look). Something new wins here,
 * so the count reads. It perks when something urgent arrives, cheers when
 * something was handled and points an agent off when it starts a fix
 * (`doppelReact`). Next to it, the number of new things, the one coloured
 * mark doppel puts in the chrome.
 *
 * Clicking it shows doppel's space (`DoppelSpace`): the chat filling the
 * grid area in place of the terminals, as a project tab shows its grid. A
 * project tab, any other navigation or a spawn goes back to the terminals,
 * and so does a second click on the face. The `open-doppel` shortcut and the
 * toasts open it too. Switched off, the space says what doppel is and what
 * switching it on costs. The always-on parts (listener, shortcut, toasts,
 * briefing, first look) live in `DoppelRoot`.
 */

import {
  type Component,
  Show,
  Suspense,
  createEffect,
  createMemo,
  createSignal,
  lazy,
  on,
} from "solid-js";

import {
  type DoppelPresence,
  type DoppelView,
  closeDoppelInbox,
  doppelInbox,
  doppelMood,
  doppelOverview,
  doppelView,
  setDoppelEnabled,
  toggleDoppelInbox,
} from "../lib/doppel";
import { openSettingsSection } from "../lib/settingsNav";
import { type ProjectListItem, activeProjectSlug, projectStore } from "../stores/projectStore";
import { DoppelFigure } from "./doppel-figure";
import { DoppelDisclaimer, DoppelPreviewTag } from "./doppel-parts";
import "./doppel-chat.css";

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

/** doppel's tab in the top row. */
export const Doppel: Component = () => {
  const watched = createMemo(watchedProjects);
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
  const open = () => doppelInbox().open;
  // The count is said once: the status line often says it already.
  const label = () => {
    const n = unseen();
    const said = /\bnew\b/.test(line());
    return `doppel: ${line()}${n > 0 && !said ? ` (${n} new)` : ""}`;
  };

  return (
    <button
      type="button"
      aria-label={label()}
      aria-pressed={open()}
      title={label()}
      class="focus-ring inline-flex h-7 shrink-0 items-center gap-0.5 rounded-md px-1.5 transition-colors duration-150 hover:text-foreground"
      classList={{
        // Shown, it is the selected tab, the way a project tab is.
        "bg-selected ring-1 ring-inset ring-border-strong text-foreground": open(),
        "hover:bg-selected/40": !open(),
        "text-foreground-dim": !open() && presence() === "off",
        "text-foreground": !open() && presence() === "attention",
        "text-foreground-subtle": !open() && presence() !== "off" && presence() !== "attention",
      }}
      data-testid="doppel-trigger"
      data-presence={presence()}
      data-open={open() ? "" : undefined}
      onClick={() => toggleDoppelInbox()}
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
    </button>
  );
};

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
      class="mx-auto flex min-h-full w-full max-w-[460px] flex-col items-center justify-center gap-5 px-6 py-10 text-center"
      data-testid="doppel-off"
    >
      <DoppelFigure class="w-40 text-foreground" stage depth={3} mood="asleep" />
      <div class="space-y-2">
        <h2 class="flex items-center justify-center gap-2 text-[22px] font-semibold tracking-tight text-foreground">
          doppel is off.
          <DoppelPreviewTag />
        </h2>
        <p class="text-[14px] leading-relaxed text-foreground-subtle">
          doppel is a second you for the things you do not get to: it reads what your sessions
          finish with, checks GitHub for reviews waiting on you, failing CI, security alerts,
          deployments and new issues, researches your dependencies online, and tells you only what
          nobody is handling.
        </p>
      </div>
      <DoppelDisclaimer class="rounded-xl bg-surface-sunken px-3.5 py-2.5 text-left text-[12.5px] leading-relaxed text-foreground" />
      <div class="flex gap-2">
        <button type="button" class="doppel-chip focus-ring" data-primary="" onClick={turnOn}>
          Turn on
        </button>
        <button
          type="button"
          class="doppel-chip focus-ring"
          // Settings open over the space; closing them comes back here.
          onClick={() => openSettingsSection("doppel")}
        >
          Set a budget first
        </button>
      </div>
      <Show when={error()}>
        {(text) => (
          <p class="text-[13px] text-foreground" role="status" data-testid="doppel-off-error">
            Could not turn it on: {text()}
          </p>
        )}
      </Show>
    </div>
  );
};

const ChatLoading: Component = () => (
  <div
    class="grid h-full place-items-center text-[13px] text-muted-foreground"
    role="status"
    data-testid="doppel-chat-loading"
  >
    Loading…
  </div>
);

/** Nothing to talk about yet: no project, or the active one is not watched. */
const NothingWatched: Component = () => (
  <div
    class="mx-auto flex min-h-full max-w-[420px] flex-col items-center justify-center gap-4 px-6 text-center"
    data-testid="doppel-nothing"
  >
    <DoppelFigure class="w-32 text-foreground" stage depth={3} mood="idle" />
    <div class="space-y-1.5">
      <h2 class="text-[20px] font-semibold tracking-tight text-foreground">doppel</h2>
      <p class="text-[14px] leading-relaxed text-foreground-subtle">
        Nothing for this project yet. Add or open a project and doppel starts watching it.
      </p>
    </div>
  </div>
);

/**
 * doppel's space: mounted over the grid area while it is shown. It covers
 * the terminals with the canvas; the native grid draws none under it. Its
 * z-index is above every layer of the grid's own web overlays (a maximized
 * pane's frame, the review picker).
 */
export const DoppelSpace: Component = () => {
  const watched = createMemo(watchedProjects);
  const active = createMemo(() => watched().find((w) => w.project.slug === activeProjectSlug()));
  // What the chat shows. It keeps the last project it had, so the chat's
  // own late work (a seen-mark flushed after it closed) never reads nothing.
  const inboxOf = createMemo<Watched | undefined>((last) => active() ?? last);
  const inboxSlug = () => inboxOf()?.project.slug;
  const allOff = () => watched().length > 0 && watched().every((w) => !w.view.enabled);

  // The space speaks with the active project's voice; switching projects
  // goes to that project's terminals.
  createEffect(on(activeProjectSlug, () => closeDoppelInbox(), { defer: true }));

  return (
    <section
      class="doppel-space absolute inset-0 z-50 overflow-y-auto bg-canvas"
      aria-label="doppel"
      data-testid="doppel-space"
      data-mode={allOff() ? "off" : "chat"}
    >
      <Show when={!allOff()} fallback={<DoppelOff />}>
        <Show when={active() && inboxOf()} fallback={<NothingWatched />}>
          {/* Keyed by the project, so another project gets a fresh chat,
              while the chat's props keep reading `inboxOf()`, which is never
              empty once set. */}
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
    </section>
  );
};

/** Mount once over the grid area: renders the space only while it is shown. */
export const DoppelSpaceHost: Component = () => (
  <Show when={doppelInbox().open}>
    <DoppelSpace />
  </Show>
);

export default Doppel;
