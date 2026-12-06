/**
 * A small menu over the native grid, at window coordinates the grid
 * reported: the tab menu (`tab-menu.tsx`) and the menu of where to run a
 * suggested command (`command-menu.tsx`).
 *
 * It is a web overlay over the native grid, which the overlay scan
 * (`nativeGrid.ts` `findGridOverlays`) picks up: the menu paints opaque, so
 * the grid cuts it out; its click-away backdrop paints a just-visible tint,
 * so the grid reports it as a veil and passes the clicks around the menu to
 * it — a click beside the menu closes the menu instead of reaching a
 * terminal. It sits at window coordinates taken when it opens, so it closes
 * when the view, the panes or the grid's box move (`placement`).
 *
 * Its items stack (`layout: "column"`, the default), or sit side by side in
 * one bordered group after a lead text (`"row"`: "Run in [a] | [b]").
 *
 * Keyboard: the menu takes focus when it opens; ArrowDown / ArrowUp (in a
 * row ArrowRight / ArrowLeft too, and Tab / Shift+Tab) move through the
 * items that can run, wrapping, Home / End jump to the first / last, Enter
 * or Space runs the focused item, Escape closes. A grid terminal may hold
 * the keyboard (a click on the grid does not move it): the keyboard rule
 * (`keyboardHandoff.ts`) hands it to the webview while the menu has focus
 * and back to the focused pane's terminal after. A web element that had
 * focus (an open find bar, say) gets it back when the menu closes — unless
 * an item moved the keyboard on itself or the user put it somewhere else
 * meanwhile.
 */
import {
  Component,
  For,
  type JSX,
  Show,
  createEffect,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";

import { cx } from "../../lib/cva";

export interface GridMenuItem {
  label: JSX.Element;
  /** What assistive tech reads, when `label` alone does not say it. */
  ariaLabel?: string;
  title?: string;
  /** Why the item cannot run now: it shows, greyed, with this as its tip. */
  disabled?: string;
  /** Runs the action; true when it moved the keyboard on itself. */
  run: () => boolean;
}

export interface GridMenuProps {
  /** Window CSS pixels: the menu's top-left. */
  x: number;
  y: number;
  /** What the menu is about, for assistive tech. */
  label: string;
  /** Over the items (the command a menu is about). */
  heading?: JSX.Element;
  /** Stacked items (default), or side by side after `lead`. */
  layout?: "column" | "row";
  /** A row's text before its items ("Run in"). */
  lead?: string;
  /** Muted, under the items. */
  footnote?: JSX.Element;
  items: () => GridMenuItem[];
  /** Changes when what the menu is placed against moves. */
  placement: () => string;
  onClose: () => void;
  /** Prefix of the layer's and backdrop's test ids. */
  testId: string;
  /** Width class of the menu. */
  width?: string;
}

const ITEM_STATES =
  "hover:bg-accent hover:text-accent-foreground focus-visible:bg-accent focus-visible:text-accent-foreground disabled:cursor-default disabled:opacity-40 disabled:hover:bg-transparent disabled:hover:text-inherit";
const ITEM_CLASS = `flex w-full items-center gap-2 rounded px-2 py-1 text-left ${ITEM_STATES}`;
/** An item in a row: one segment of the group. */
const SEGMENT_CLASS = `flex items-center justify-center gap-1.5 px-2.5 py-1.5 outline-none ${ITEM_STATES}`;

/** Put the focus back on `home` (the element that had it as the menu
 *  opened) as `closing` goes, unless the user moved it somewhere else
 *  meanwhile. */
function returnFocus(home: Element | null, closing: Element | undefined): void {
  const active = document.activeElement;
  const stillHere = !active || active === document.body || !!closing?.contains(active);
  if (!stillHere) return;
  if (home instanceof HTMLElement && home.isConnected && home !== document.body) home.focus();
}

export const GridMenu: Component<GridMenuProps> = (props) => {
  let menuEl: HTMLDivElement | undefined;
  // Set when the menu closes by running an item that moved the keyboard on.
  let keyboardMoved = false;
  // The web element with focus now, before the menu takes it.
  const home = untrack(() => document.activeElement);

  const choose = (item: GridMenuItem): void => {
    if (item.disabled) return;
    keyboardMoved = item.run();
    props.onClose();
  };

  const buttons = (): HTMLButtonElement[] =>
    menuEl
      ? Array.from(menuEl.querySelectorAll<HTMLButtonElement>("button[role=menuitem]:enabled"))
      : [];

  const row = (): boolean => props.layout === "row";

  const onKeyDown = (e: KeyboardEvent): void => {
    const list = buttons();
    const at = list.indexOf(document.activeElement as HTMLButtonElement);
    const focusAt = (i: number): void => list[(i + list.length) % list.length]?.focus();
    const key = row() ? ({ ArrowRight: "ArrowDown", ArrowLeft: "ArrowUp" }[e.key] ?? e.key) : e.key;
    switch (key) {
      case "ArrowDown":
        focusAt(at < 0 ? 0 : at + 1);
        break;
      case "ArrowUp":
        focusAt(at < 0 ? list.length - 1 : at - 1);
        break;
      case "Tab":
        focusAt(at < 0 ? (e.shiftKey ? list.length - 1 : 0) : at + (e.shiftKey ? -1 : 1));
        break;
      case "Home":
        focusAt(0);
        break;
      case "End":
        focusAt(list.length - 1);
        break;
      case "Escape":
        props.onClose();
        break;
      default:
        // Enter and Space reach the focused button itself.
        return;
    }
    e.preventDefault();
    e.stopPropagation();
  };

  onMount(() => {
    if (!menuEl) return;
    // Keep the menu inside the window.
    const maxX = window.innerWidth - menuEl.offsetWidth - 4;
    const maxY = window.innerHeight - menuEl.offsetHeight - 4;
    menuEl.style.left = `${Math.max(4, Math.min(props.x, maxX))}px`;
    menuEl.style.top = `${Math.max(4, Math.min(props.y, maxY))}px`;
    menuEl.focus();
  });
  onCleanup(() => {
    if (!keyboardMoved) returnFocus(home, menuEl);
  });

  const itemButton = (item: GridMenuItem, cls: string): JSX.Element => (
    <button
      type="button"
      role="menuitem"
      tabIndex={-1}
      class={cls}
      aria-label={item.ariaLabel}
      title={item.disabled ?? item.title}
      disabled={item.disabled !== undefined}
      onClick={() => choose(item)}
    >
      {item.label}
    </button>
  );

  // The view changed or the panes moved: the menu would float over panes it
  // is not about.
  const placed = untrack(() => props.placement());
  createEffect(() => {
    if (props.placement() !== placed) props.onClose();
  });

  return (
    <div class="fixed inset-0 z-50" data-testid={`${props.testId}-layer`}>
      {/* Click-away backdrop. It carries a just-visible tint, so the native
          grid takes it for a veil and lets the clicks through. */}
      <div
        class="absolute inset-0"
        data-testid={`${props.testId}-backdrop`}
        style={{ "background-color": "rgba(0, 0, 0, 0.02)" }}
        onPointerDown={() => props.onClose()}
        onContextMenu={(e) => {
          e.preventDefault();
          props.onClose();
        }}
      />
      <div
        ref={(el) => (menuEl = el)}
        class={cx(
          "floating-surface fixed rounded-xl border border-border bg-popover p-1 text-xs normal-case outline-none",
          props.width ?? "w-48",
        )}
        role="menu"
        tabIndex={-1}
        aria-label={props.label}
        aria-orientation={row() ? "horizontal" : "vertical"}
        style={{ left: `${props.x}px`, top: `${props.y}px` }}
        onKeyDown={onKeyDown}
        onContextMenu={(e) => e.preventDefault()}
      >
        {props.heading}
        <Show
          when={row()}
          fallback={<For each={props.items()}>{(item) => itemButton(item, ITEM_CLASS)}</For>}
        >
          <div class="flex items-center gap-2 px-2 pt-2 pb-1">
            <Show when={props.lead}>
              <span class="text-muted-foreground">{props.lead}</span>
            </Show>
            <div class="flex items-stretch overflow-hidden rounded-md border border-border">
              <For each={props.items()}>
                {(item, index) => (
                  <>
                    <Show when={index() > 0}>
                      <span aria-hidden="true" class="w-px self-stretch bg-border" />
                    </Show>
                    {itemButton(item, SEGMENT_CLASS)}
                  </>
                )}
              </For>
            </div>
          </div>
        </Show>
        <Show when={props.footnote}>
          <div class="px-2 pt-1 pb-1 text-[11px] text-muted-foreground">{props.footnote}</div>
        </Show>
      </div>
    </div>
  );
};
