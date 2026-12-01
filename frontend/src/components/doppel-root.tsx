/**
 * Doppel's always-on parts, mounted once at the app root next to the
 * attention toasts so they keep working while the sidebar is hidden:
 *
 *   • the `doppel-changed` / `doppel-dispatch` listener,
 *   • every project's view kept loaded (the dot speaks for all of them),
 *   • the `open-doppel` shortcut (reveals the sidebar, which anchors the
 *     inbox, when it is hidden),
 *   • the arrival toast. It carries the card: the most pressing new item,
 *     its project and the one action the card recommends, plus "Open".
 *     Only risks and what sits in review, ship and operate interrupt;
 *     ideas, plans and loose ends only light the dot. Doppel answering the
 *     user (a reply, an investigation's report) gets a toast too.
 *
 * The sidebar line (`sidebar/doppel.tsx`) owns the dot and the popover.
 */

import {
  Component,
  Show,
  createEffect,
  createMemo,
  createSignal,
  onMount,
  untrack,
} from "solid-js";
import { toast } from "solid-sonner";

import {
  DOPPEL_ACTION_COST,
  DOPPEL_ACTION_LABEL,
  DOPPEL_KIND_LABEL,
  type DoppelItem,
  type DoppelMark,
  type DoppelMessage,
  type DoppelToastPick,
  type DoppelView,
  allDoppelViews,
  doppelActions,
  doppelArrivals,
  doppelInbox,
  doppelMark,
  doppelStage,
  doppelToastPick,
  doppelView,
  ensureDoppelListener,
  openDoppelInbox,
  performDoppelAction,
  refreshDoppel,
} from "../lib/doppel";
import { useKeymapAction } from "../lib/keymapContext";
import { activeProjectSlug, projectBySlug, projectStore } from "../stores/projectStore";

const TOAST_ID = "doppel-new";
const TOAST_MS = 10_000;

/** First line of a message, short enough for a toast. */
function gist(text: string): string {
  const line = text.trim().split("\n")[0] ?? "";
  return line.length > 160 ? `${line.slice(0, 159)}…` : line;
}

/** The arrival toast. Exported for tests. */
export const DoppelToast: Component<{ pick: DoppelToastPick; toastId: string }> = (props) => {
  const slug = () => props.pick.slug;
  const project = () => projectBySlug().get(slug()) ?? null;
  const item = () => (props.pick.kind === "item" ? props.pick.item : undefined);
  // The live card, not the snapshot: it may have been claimed or dismissed
  // since the toast went up, and then it recommends nothing.
  const live = createMemo(() => {
    const i = item();
    return i ? doppelView(slug())?.items.find((x) => x.id === i.id) : undefined;
  });
  const primary = createMemo(() => {
    const i = live();
    const view = doppelView(slug());
    return i && view && i.status === "open" ? doppelActions(i, view).primary : null;
  });
  const [busy, setBusy] = createSignal(false);

  const label = () => {
    const pick = props.pick;
    if (pick.kind === "message") return pick.about ? `re: ${pick.about}` : "replied";
    const what = `${doppelStage(pick.item)} · ${DOPPEL_KIND_LABEL[pick.item.kind]}`;
    return pick.more > 0 ? `${what} · +${pick.more} more` : what;
  };
  const text = () =>
    props.pick.kind === "item" ? props.pick.item.title : gist(props.pick.message.text);

  const open = () => {
    openDoppelInbox({ scope: slug() === activeProjectSlug() ? "project" : "all" });
    toast.dismiss(props.toastId);
  };
  const act = async () => {
    const action = primary();
    const i = live();
    const view = doppelView(slug());
    if (!action || !i || !view || busy()) return;
    setBusy(true);
    const error = await performDoppelAction(action, {
      slug: slug(),
      rootPath: project()?.rootPath,
      view,
      item: i,
    });
    setBusy(false);
    toast.dismiss(props.toastId);
    if (error) toast(error, { id: `${TOAST_ID}-failed` });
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
              {project()?.name ?? "Doppel"}
            </span>
            <span
              class="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground"
              data-testid="doppel-toast-label"
            >
              Doppel · {label()}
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
        <Show when={primary()}>
          {(action) => (
            <button
              type="button"
              class="focus-ring rounded-md bg-foreground px-2.5 py-1.5 text-[11px] leading-none font-medium text-background hover:opacity-90 disabled:opacity-40"
              disabled={busy()}
              title={
                action() === "fix" && live()?.outsideInput
                  ? "Never started automatically: this came from text written outside the project."
                  : undefined
              }
              data-testid="doppel-toast-primary"
              onClick={() => void act()}
            >
              {DOPPEL_ACTION_LABEL[action()]}
              <span class="font-normal opacity-60"> · {DOPPEL_ACTION_COST[action()]}</span>
            </button>
          )}
        </Show>
        <button
          type="button"
          class="focus-ring rounded-md px-2.5 py-1.5 text-[11px] leading-none font-medium"
          classList={{
            "bg-active text-foreground-subtle hover:text-foreground": primary() != null,
            "bg-foreground text-background hover:opacity-90": primary() == null,
          }}
          data-testid="doppel-toast-open"
          onClick={open}
        >
          Open
        </button>
      </div>
    </div>
  );
};

/** Renders nothing; mount once inside `KeymapProvider`, next to `<Toaster />`. */
export const DoppelRoot: Component = () => {
  onMount(() => void ensureDoppelListener());

  // One Doppel for every project: keep all of them loaded so the dot can
  // speak for the ones that are not on screen.
  createEffect(() => {
    const active = activeProjectSlug();
    for (const p of projectStore.items) {
      if (!p.hidden || p.slug === active) void refreshDoppel(p.slug);
    }
  });

  // The shortcut opens the inbox with the cursor in the message box.
  useKeymapAction("open-doppel", () => {
    if (!doppelView(activeProjectSlug())) return;
    openDoppelInbox({ focusComposer: true });
  });

  // Something arrived while the inbox is closed: say so once, where the user
  // is looking, and carry the card. A project's first load is a baseline,
  // never news.
  const marks = new Map<string, DoppelMark>();
  createEffect(() => {
    const arrived: { view: DoppelView; items: DoppelItem[]; messages: DoppelMessage[] }[] = [];
    for (const view of allDoppelViews()) {
      const before = marks.get(view.projectSlug);
      marks.set(view.projectSlug, doppelMark(view));
      if (!before || !view.enabled) continue;
      const found = doppelArrivals(before, view);
      if (found.items.length + found.messages.length > 0) arrived.push({ view, ...found });
    }
    if (arrived.length === 0 || untrack(doppelInbox).open) return;
    const pick = doppelToastPick(arrived, untrack(activeProjectSlug));
    if (!pick) return;
    toast(() => <DoppelToast pick={pick} toastId={TOAST_ID} />, {
      id: TOAST_ID,
      duration: TOAST_MS,
      classNames: { content: "min-w-0 flex-1", title: "w-full" },
    });
  });

  return null;
};

export default DoppelRoot;
