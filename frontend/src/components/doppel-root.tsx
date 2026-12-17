/**
 * doppel's always-on parts, mounted once at the app root next to the
 * attention toasts:
 *
 *   • the `doppel-changed` listener, and every project's view kept loaded
 *     (the face speaks for all of them),
 *   • the `open-doppel` shortcut (shows doppel's space with the cursor in
 *     the message box, or goes back to the terminals),
 *   • the face's reactions: it perks up when something urgent arrives,
 *     cheers when something was handled, and points an agent off when a fix
 *     starts,
 *   • the arrival toast. It carries the card: the most pressing new item,
 *     its project and the one action the card recommends, plus "Open".
 *     Only risks and what sits in review, ship and operate interrupt;
 *     ideas, plans and loose ends only count as new. doppel answering the
 *     user (a reply, an investigation's report) gets a toast too,
 *   • "while you were away": the window's focus is reported to the backend,
 *     and coming back after half an hour or more shows a short briefing,
 *     once per return, when something was raised or handled meanwhile; a
 *     return to nothing new says nothing. It stays in the chat,
 *   • the first look: a project doppel has never looked at gets one as soon
 *     as it is the active project, and its result arrives as a toast with
 *     the face reacting, instead of a list appearing in silence.
 *
 * The face and its space are `doppel.tsx`, the chat `doppel-chat.tsx`.
 */

import {
  Component,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";
import { toast } from "solid-sonner";
import { openSettingsSection } from "../lib/settingsNav";

import {
  DOPPEL_KIND_LABEL,
  type DoppelBriefing,
  type DoppelFixStartedEvent,
  type DoppelItem,
  type DoppelMessage,
  type DoppelSnapshot,
  type DoppelToastPick,
  type DoppelView,
  allDoppelViews,
  closeDoppelInbox,
  doppelArrivals,
  doppelBriefingLines,
  doppelBriefingDue,
  doppelBriefingQuiet,
  doppelBriefingReaction,
  doppelBriefingSince,
  doppelInbox,
  doppelNeedsFirstLook,
  doppelReact,
  doppelReceipt,
  doppelSnapshot,
  doppelStage,
  doppelToastPick,
  doppelTopCard,
  doppelView,
  ensureDoppelListener,
  fetchDoppelBriefing,
  finishDoppelReset,
  listenDoppelFixStarted,
  markDoppelFirstLookStarted,
  openDoppelInbox,
  refreshDoppel,
  runDoppelNow,
  setDoppelBriefing,
  setDoppelPresence,
  showDoppelSession,
} from "../lib/doppel";
import { useKeymapAction } from "../lib/keymapContext";
import { activeProjectSlug, projectBySlug, projectStore } from "../stores/projectStore";
import { DoppelFigure } from "./doppel-figure";
import { DoppelActionButton, DoppelBriefingView, doppelLiveAction } from "./doppel-parts";

const TOAST_ID = "doppel-new";
const BRIEFING_TOAST_ID = "doppel-briefing";
const FIX_TOAST_ID = "doppel-fix";
const TOAST_MS = 10_000;
const BRIEFING_MS = 15_000;
const TOAST_CLASSES = { content: "min-w-0 flex-1", title: "w-full" };
/** How long a first look may still be running before its toast gives up. */
const FIRST_LOOK_WAIT_MS = 5 * 60_000;

/** First line of a message, short enough for a toast. */
function gist(text: string): string {
  const line = text.trim().split("\n")[0] ?? "";
  return line.length > 160 ? `${line.slice(0, 159)}…` : line;
}

/** A project's name for a line that names projects. */
const nameOf = (slug: string) => projectBySlug().get(slug)?.name ?? slug;

const OPEN_BUTTON =
  "focus-ring rounded-md px-2.5 py-1.5 text-[11px] leading-none font-medium bg-active text-foreground-subtle hover:text-foreground";
const OPEN_BUTTON_ALONE =
  "focus-ring rounded-md px-2.5 py-1.5 text-[11px] leading-none font-medium bg-foreground text-background hover:opacity-90";

/** After a toast's action ran: close it, and say what went wrong if anything. */
function afterToastAction(toastId: string, error: string | null): void {
  toast.dismiss(toastId);
  if (error) toast(error, { id: `${TOAST_ID}-failed` });
}

/** The arrival toast. Exported for tests. */
export const DoppelToast: Component<{ pick: DoppelToastPick; toastId: string }> = (props) => {
  const slug = () => props.pick.slug;
  const project = () => projectBySlug().get(slug()) ?? null;
  // The live card, not the snapshot: it may have been claimed or dismissed
  // since the toast went up, and then it recommends nothing.
  const live = createMemo(() =>
    props.pick.kind === "item" ? doppelLiveAction(slug(), props.pick.item.id) : null,
  );

  const label = () => {
    const pick = props.pick;
    if (pick.kind === "message") return pick.about ? `re: ${pick.about}` : "replied";
    const what = `${doppelStage(pick.item)} · ${DOPPEL_KIND_LABEL[pick.item.kind]}`;
    return pick.more > 0 ? `${what} · +${pick.more} more` : what;
  };
  const text = () =>
    props.pick.kind === "item" ? props.pick.item.title : gist(props.pick.message.text);

  const open = () => {
    openDoppelInbox({ about: { project: slug() } });
    toast.dismiss(props.toastId);
  };

  return (
    <div
      class="flex w-full flex-col gap-2"
      data-testid="doppel-toast"
      // Never take focus from the pane the user is typing in (see the
      // attention toasts): clicks still fire, focus stays put.
      onMouseDown={(e) => e.preventDefault()}
    >
      <button
        type="button"
        class="flex min-w-0 flex-1 items-start gap-2.5 text-left focus:outline-none"
        onClick={open}
      >
        <span
          class="w-4 shrink-0 text-center font-mono text-[15px] leading-none font-semibold"
          style={{ color: project()?.color }}
        >
          {project()?.sigil ?? "·"}
        </span>
        <span class="flex min-w-0 flex-1 flex-col gap-0.5">
          <span class="flex min-w-0 items-baseline gap-2">
            <span class="shrink-0 text-[12.5px] font-medium text-foreground">
              {project()?.name ?? "doppel"}
            </span>
            <span
              class="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground"
              data-testid="doppel-toast-label"
            >
              doppel · {label()}
            </span>
          </span>
          <span
            class="line-clamp-2 text-[11.5px] leading-snug text-foreground-subtle"
            title={text()}
            data-testid="doppel-toast-text"
          >
            {text()}
          </span>
        </span>
      </button>
      <div class="flex gap-1.5 pl-[26px]">
        <Show when={live()}>
          {(l) => (
            <DoppelActionButton
              action={l().action}
              item={l().item}
              view={l().view}
              rootPath={project()?.rootPath}
              primary
              tone="solid"
              testId="doppel-toast-primary"
              onDone={(error) => afterToastAction(props.toastId, error)}
            />
          )}
        </Show>
        <button
          type="button"
          class={live() ? OPEN_BUTTON : OPEN_BUTTON_ALONE}
          data-testid="doppel-toast-open"
          onClick={open}
        >
          Open
        </button>
      </div>
    </div>
  );
};

/** "While you were away": what it handled first, then what needs you, what
 *  it checked and what it cost. Exported for tests. */
export const DoppelBriefingToast: Component<{ briefing: DoppelBriefing; toastId: string }> = (
  props,
) => {
  const away = () => doppelBriefingLines(props.briefing, nameOf).away;
  const open = () => {
    openDoppelInbox({ about: "all" });
    toast.dismiss(props.toastId);
  };
  return (
    <div
      class="flex w-full items-start gap-2.5"
      data-testid="doppel-briefing-toast"
      onMouseDown={(e) => e.preventDefault()}
    >
      <DoppelFigure
        class="size-8 shrink-0 text-foreground"
        depth={2}
        mood="idle"
        greet={untrack(() => doppelBriefingReaction(props.briefing))}
      />
      <div class="flex min-w-0 flex-1 flex-col gap-1">
        <span class="text-[12.5px] font-medium text-foreground">
          While you were away · {away()}
        </span>
        <DoppelBriefingView
          briefing={props.briefing}
          compact
          onAction={(error) => afterToastAction(props.toastId, error)}
        />
        <div>
          <button
            type="button"
            class={OPEN_BUTTON}
            data-testid="doppel-briefing-open"
            onClick={open}
          >
            Open chat
          </button>
        </div>
      </div>
    </div>
  );
};

/** A project's first look, arriving: what it found with its one action, or
 *  what "nothing" covers. Exported for tests. */
export const DoppelFirstLookToast: Component<{ slug: string; toastId: string }> = (props) => {
  const view = () => doppelView(props.slug);
  const project = () => projectBySlug().get(props.slug);
  const open = () => view()?.items.filter((i) => i.status === "open") ?? [];
  const top = () => {
    const v = view();
    return v ? doppelTopCard([v], props.slug) : null;
  };
  const live = () => {
    const t = top();
    return t ? doppelLiveAction(props.slug, t.item.id) : null;
  };
  const receipt = () => {
    const v = view();
    return doppelReceipt(v ? [v] : [], Date.now(), nameOf);
  };
  const found = () => open().length;
  const openInbox = () => {
    openDoppelInbox({ about: { project: props.slug } });
    toast.dismiss(props.toastId);
  };
  return (
    <div
      class="flex w-full items-start gap-2.5"
      data-testid="doppel-first-look"
      onMouseDown={(e) => e.preventDefault()}
    >
      <DoppelFigure
        class="size-8 shrink-0 text-foreground"
        depth={2}
        mood="idle"
        greet={untrack(found) > 0 ? "perk" : "cheer"}
      />
      <div class="flex min-w-0 flex-1 flex-col gap-1 text-[11.5px] leading-snug">
        <span class="text-[12.5px] font-medium text-foreground">
          doppel had a first look at {project()?.name ?? "this project"}
        </span>
        <Show
          when={top()}
          fallback={
            <span class="text-foreground-subtle" data-testid="doppel-first-look-text">
              Nothing needs you right now. {receipt().line}.
              <Show when={receipt().blind}>
                {(line) => <span class="block text-muted-foreground">{line()}</span>}
              </Show>
            </span>
          }
        >
          {(t) => (
            <>
              <span class="text-foreground-subtle" data-testid="doppel-first-look-text">
                Found {found()} {found() === 1 ? "thing" : "things"} nobody is handling. The most
                pressing:
              </span>
              <span class="line-clamp-2 text-foreground" title={t().item.title}>
                {t().item.title}
              </span>
            </>
          )}
        </Show>
        <div class="flex gap-1.5">
          <Show when={live()}>
            {(l) => (
              <DoppelActionButton
                action={l().action}
                item={l().item}
                view={l().view}
                rootPath={project()?.rootPath}
                primary
                tone="solid"
                testId="doppel-first-look-primary"
                onDone={(error) => afterToastAction(props.toastId, error)}
              />
            )}
          </Show>
          <button
            type="button"
            class={live() ? OPEN_BUTTON : OPEN_BUTTON_ALONE}
            data-testid="doppel-first-look-open"
            onClick={openInbox}
          >
            Open chat
          </button>
        </div>
      </div>
    </div>
  );
};

/** A fix doppel started on its own: what for, where, and the way to watch
 *  it. A fix that was clicked needs no toast. Exported for tests. */
export const DoppelFixToast: Component<{ started: DoppelFixStartedEvent; toastId: string }> = (
  props,
) => {
  const project = () => projectBySlug().get(props.started.projectSlug);
  const item = () =>
    doppelView(props.started.projectSlug)?.items.find((i) => i.id === props.started.itemId);
  const [gone, setGone] = createSignal(false);
  const show = () => {
    const i = item();
    if (i && showDoppelSession(props.started.projectSlug, i)) toast.dismiss(props.toastId);
    else setGone(true);
  };
  return (
    <div
      class="flex w-full flex-col gap-2"
      data-testid="doppel-fix-toast"
      onMouseDown={(e) => e.preventDefault()}
    >
      <span class="flex min-w-0 flex-col gap-0.5">
        <span class="text-[12.5px] font-medium text-foreground">
          doppel started a fix on its own
        </span>
        <span class="line-clamp-2 text-[11.5px] leading-snug text-foreground-subtle">
          {project()?.name ? `${project()!.name} · ` : ""}
          {item()?.title ?? "a card"}
        </span>
        <span class="truncate font-mono text-[11px] text-muted-foreground">
          in the background on {props.started.branch}
        </span>
      </span>
      <div class="flex gap-1.5">
        <button
          type="button"
          class={OPEN_BUTTON_ALONE}
          data-testid="doppel-fix-show"
          onClick={show}
        >
          Show the session
        </button>
        <Show when={gone()}>
          <span class="self-center text-[11px] text-muted-foreground">
            That session is no longer running.
          </span>
        </Show>
      </div>
    </div>
  );
};

/** Renders nothing; mount once inside `KeymapProvider`, next to `<Toaster />`. */
export const DoppelRoot: Component = () => {
  onMount(() => void ensureDoppelListener());
  onMount(() => {
    void finishDoppelReset()
      .then((reset) => {
        if (reset) openSettingsSection("doppel");
      })
      .catch((e) =>
        toast(`Could not finish resetting doppel. ${String(e)}`, { duration: Infinity }),
      );
  });

  // Every fix the backend starts sends an agent off: the face points it on
  // its way. One doppel started on its own runs in the background, unasked:
  // say so once.
  onMount(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    void listenDoppelFixStarted((started) => {
      doppelReact("send");
      if (!started.auto) return;
      void refreshDoppel(started.projectSlug).then(() =>
        toast(() => <DoppelFixToast started={started} toastId={FIX_TOAST_ID} />, {
          id: FIX_TOAST_ID,
          duration: BRIEFING_MS,
          classNames: TOAST_CLASSES,
        }),
      );
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    onCleanup(() => {
      gone = true;
      unlisten?.();
    });
  });

  // One doppel for every project: keep all of them loaded so the face can
  // speak for the ones that are not on screen.
  createEffect(() => {
    const active = activeProjectSlug();
    for (const p of projectStore.items) {
      if (!p.hidden || p.slug === active) void refreshDoppel(p.slug);
    }
  });

  // The shortcut shows doppel's space with the cursor in the message box,
  // and pressed there, goes back to the terminals.
  useKeymapAction("open-doppel", () => {
    if (doppelInbox().open) {
      closeDoppelInbox();
      return;
    }
    if (!doppelView(activeProjectSlug())) return;
    openDoppelInbox({ focusComposer: true });
  });

  // Something arrived: the face reacts, and while the chat is closed one
  // toast says so where the user is looking, carrying the card. A project's
  // first load is a baseline, never news.
  const snapshots = new Map<string, DoppelSnapshot>();
  createEffect(() => {
    const arrived: { view: DoppelView; items: DoppelItem[]; messages: DoppelMessage[] }[] = [];
    let handled = 0;
    for (const view of allDoppelViews()) {
      const before = snapshots.get(view.projectSlug);
      snapshots.set(view.projectSlug, doppelSnapshot(view));
      if (!before || !view.enabled) continue;
      const found = doppelArrivals(before, view);
      handled += found.handled.length;
      if (found.items.length + found.messages.length > 0) arrived.push({ view, ...found });
    }
    if (arrived.some((a) => a.items.length > 0)) doppelReact("perk");
    else if (handled > 0) doppelReact("cheer");
    if (arrived.length === 0 || untrack(doppelInbox).open) return;
    const pick = doppelToastPick(arrived, untrack(activeProjectSlug));
    if (!pick) return;
    toast(() => <DoppelToast pick={pick} toastId={TOAST_ID} />, {
      id: TOAST_ID,
      duration: TOAST_MS,
      classNames: TOAST_CLASSES,
    });
  });

  // ── While you were away ────────────────────────────────────────────────
  let shownFor: number | null = null;
  let checking = false;
  const checkBriefing = async (): Promise<void> => {
    if (checking) return;
    checking = true;
    try {
      // Asked before reporting the return, so it is still the time the user left.
      const since = await doppelBriefingSince();
      if (since == null || !doppelBriefingDue(since, Date.now(), shownFor)) return;
      shownFor = since;
      const b = await fetchDoppelBriefing(null, since);
      // Nothing raised, handled, merged or followed while the user was
      // away: nothing happened, so nothing is said, not even that all was
      // quiet or that raum was closed meanwhile (the chat's receipt says
      // what was checked).
      if (!b || doppelBriefingQuiet(b)) return;
      setDoppelBriefing(b);
      const reaction = doppelBriefingReaction(b);
      if (reaction) doppelReact(reaction);
      toast(() => <DoppelBriefingToast briefing={b} toastId={BRIEFING_TOAST_ID} />, {
        id: BRIEFING_TOAST_ID,
        duration: BRIEFING_MS,
        classNames: TOAST_CLASSES,
      });
    } finally {
      checking = false;
    }
  };
  onMount(() => {
    const back = () => void checkBriefing().then(() => setDoppelPresence(true));
    const away = () => void setDoppelPresence(false);
    // A locked screen or a minimized window can leave the window focused;
    // being hidden counts as away too.
    const visibility = () => (document.hidden ? away() : document.hasFocus() && back());
    if (document.hasFocus()) back();
    else away();
    window.addEventListener("focus", back);
    window.addEventListener("blur", away);
    document.addEventListener("visibilitychange", visibility);
    onCleanup(() => {
      window.removeEventListener("focus", back);
      window.removeEventListener("blur", away);
      document.removeEventListener("visibilitychange", visibility);
    });
  });

  // ── The first look ─────────────────────────────────────────────────────
  let disposed = false;
  onCleanup(() => (disposed = true));
  /** Resolves once the project has no look running (a heartbeat may have
   *  started one first, and then "look now" returns before it is done). */
  const idle = async (slug: string): Promise<void> => {
    const until = Date.now() + FIRST_LOOK_WAIT_MS;
    while (!disposed && doppelView(slug)?.running && Date.now() < until) {
      await new Promise((r) => setTimeout(r, 1000));
    }
  };
  const firstLook = async (slug: string): Promise<void> => {
    if (await runDoppelNow(slug, { firstLook: true })) return;
    await refreshDoppel(slug);
    await idle(slug);
    if (disposed) return;
    const view = doppelView(slug);
    if (!view?.enabled) return;
    doppelReact(view.items.some((i) => i.status === "open") ? "perk" : "cheer");
    if (doppelInbox().open) return;
    toast(() => <DoppelFirstLookToast slug={slug} toastId={TOAST_ID} />, {
      id: TOAST_ID,
      duration: BRIEFING_MS,
      classNames: TOAST_CLASSES,
    });
  };
  createEffect(() => {
    const slug = activeProjectSlug();
    const view = doppelView(slug);
    if (!slug || !view || !doppelNeedsFirstLook(view)) return;
    markDoppelFirstLookStarted(slug);
    void untrack(() => firstLook(slug));
  });

  return null;
};

export default DoppelRoot;
