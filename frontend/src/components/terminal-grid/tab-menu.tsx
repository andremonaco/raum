/**
 * The tab menu (a right-click on a tab: Rename…, Copy session reference,
 * Review…). The native grid draws the tabs and opens the menu from its
 * `context-menu` event at the point it reports, through `tab-menu-store.ts`;
 * Rename… starts the grid's own in-place editor on the tab
 * (`native_grid_perform` `rename`).
 *
 * `TabMenuHost` draws it once for the whole grid, portaled to
 * `document.body`. It is a web overlay over the native grid, which the
 * overlay scan (`nativeGrid.ts` `findGridOverlays`) picks up: the menu paints
 * opaque, so the grid cuts it out; its click-away backdrop paints a
 * just-visible tint, so the grid reports it as a veil and passes the clicks
 * around the menu to it — a click beside the menu closes the menu instead of
 * reaching a terminal. It sits at window coordinates taken when it opens, so
 * it closes when the view, the panes or the grid's box move (`placement`).
 *
 * Keyboard: the menu takes focus when it opens; ArrowDown / ArrowUp (and
 * Tab / Shift+Tab) move through the items, wrapping, Home / End jump to the
 * first / last, Enter or Space runs the focused item, Escape closes. A grid
 * terminal may hold the keyboard (a right-click does not move it): the
 * keyboard rule (`keyboardHandoff.ts`) hands it to the webview while the menu
 * has focus and back to the focused pane's terminal after. A web element
 * that had focus (an open find bar, say) gets it back when the menu closes —
 * unless an item moved the keyboard on (the rename editor takes it, the
 * review picker claims it) or the user put it somewhere else meanwhile.
 */
import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  onCleanup,
  onMount,
  untrack,
} from "solid-js";
import { Portal } from "solid-js/web";

import { releaseKeyboardHandoff } from "../../lib/keyboardHandoff";
import { nativeGridPerform } from "../../lib/nativeGrid";
import { copySessionReference } from "../../lib/sessionReference";
import { startReview } from "./review-spawn";
import { closeTabMenu, layoutTab, tabMenu, type TabMenuRequest } from "./tab-menu-store";
import { runtimeLayoutStore } from "../../stores/runtimeLayoutStore";

/** Put the focus back on `home` (the element that had it as the menu
 *  opened) as `closing` goes, unless the user moved it somewhere else
 *  meanwhile. */
function returnFocus(home: Element | null, closing: Element | undefined): void {
  const active = document.activeElement;
  const stillHere = !active || active === document.body || !!closing?.contains(active);
  if (!stillHere) return;
  if (home instanceof HTMLElement && home.isConnected && home !== document.body) home.focus();
}

interface MenuItem {
  label: string;
  title?: string;
  /** Runs the action; true when it moved the keyboard on itself. */
  run: () => boolean;
}

const ITEM_CLASS =
  "block w-full rounded px-2 py-1 text-left hover:bg-accent hover:text-accent-foreground focus-visible:bg-accent focus-visible:text-accent-foreground";

const TabMenu: Component<{ request: TabMenuRequest; placement: () => string }> = (props) => {
  let menuEl: HTMLDivElement | undefined;
  // Set when the menu closes by running an item that moved the keyboard on.
  let keyboardMoved = false;
  // The web element with focus now, before the menu takes it.
  const home = untrack(() => document.activeElement);

  const pane = () => runtimeLayoutStore.panes[props.request.cellId];
  const tab = () => layoutTab(props.request.cellId, props.request.tabId);
  // A session reference for agent panes, a review for an agent tab that has
  // a session.
  const isAgent = () => {
    const kind = pane()?.kind;
    return kind !== undefined && kind !== "shell" && kind !== "empty";
  };

  const items = createMemo((): MenuItem[] => {
    const { cellId, tabId } = props.request;
    const out: MenuItem[] = [];
    // The grid's in-place editor on the tab's label; it needs the tab's
    // session to find the tab, and takes the keyboard itself.
    const sessionId = tab()?.sessionId;
    if (sessionId) {
      out.push({
        label: "Rename…",
        run: () => {
          releaseKeyboardHandoff();
          nativeGridPerform(sessionId, "rename");
          return true;
        },
      });
    }
    if (isAgent()) {
      out.push({
        label: "Copy session reference",
        title:
          "Copy a reference you can paste into another agent so it can read or message this session",
        run: () => {
          void copySessionReference(tab()?.sessionId);
          return false;
        },
      });
    }
    if (isAgent() && !!tab()?.sessionId) {
      out.push({
        label: "Review…",
        title: "Review this session",
        run: () => {
          startReview(cellId, tabId);
          // The review picker takes the keyboard from the grid itself (no
          // pane is focused for the grid while it is open).
          return true;
        },
      });
    }
    return out;
  });

  const choose = (item: MenuItem): void => {
    keyboardMoved = item.run();
    closeTabMenu();
  };

  const buttons = (): HTMLButtonElement[] =>
    menuEl ? Array.from(menuEl.querySelectorAll<HTMLButtonElement>("button[role=menuitem]")) : [];

  const onKeyDown = (e: KeyboardEvent): void => {
    const list = buttons();
    const at = list.indexOf(document.activeElement as HTMLButtonElement);
    const focusAt = (i: number): void => list[(i + list.length) % list.length]?.focus();
    switch (e.key) {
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
        closeTabMenu();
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
    menuEl.style.left = `${Math.max(4, Math.min(props.request.x, maxX))}px`;
    menuEl.style.top = `${Math.max(4, Math.min(props.request.y, maxY))}px`;
    menuEl.focus();
  });
  onCleanup(() => {
    if (!keyboardMoved) returnFocus(home, menuEl);
  });

  // The tab went away under the menu (closed, moved to another pane).
  createEffect(() => {
    if (!tab()) closeTabMenu();
  });
  // The view changed or the panes moved: the menu would float over panes it
  // is not about.
  const placed = untrack(() => props.placement());
  createEffect(() => {
    if (props.placement() !== placed) closeTabMenu();
  });

  return (
    <div class="fixed inset-0 z-50" data-testid="tab-menu-layer">
      {/* Click-away backdrop. It carries a just-visible tint, so the native
          grid takes it for a veil and lets the clicks through. */}
      <div
        class="absolute inset-0"
        data-testid="tab-menu-backdrop"
        style={{ "background-color": "rgba(0, 0, 0, 0.02)" }}
        onPointerDown={() => closeTabMenu()}
        onContextMenu={(e) => {
          e.preventDefault();
          closeTabMenu();
        }}
      />
      <div
        ref={(el) => (menuEl = el)}
        class="floating-surface fixed w-48 rounded-xl border border-border bg-popover p-1 text-xs normal-case outline-none"
        role="menu"
        tabIndex={-1}
        aria-label="Tab"
        style={{ left: `${props.request.x}px`, top: `${props.request.y}px` }}
        onKeyDown={onKeyDown}
        onContextMenu={(e) => e.preventDefault()}
      >
        <For each={items()}>
          {(item) => (
            <button
              type="button"
              role="menuitem"
              tabIndex={-1}
              class={ITEM_CLASS}
              title={item.title}
              onClick={() => choose(item)}
            >
              {item.label}
            </button>
          )}
        </For>
      </div>
    </div>
  );
};

/**
 * The grid's one tab menu (`tab-menu-store.ts`). `placement` names what it is
 * placed against — the view, where the panes are drawn, the grid's box — and
 * changes whenever any of it does.
 */
export const TabMenuHost: Component<{ placement: () => string }> = (props) => (
  <Portal>
    <Show when={tabMenu()} keyed>
      {(request) => <TabMenu request={request} placement={props.placement} />}
    </Show>
  </Portal>
);
