/**
 * The tab menu (a right-click on a tab: Rename…, Copy session reference,
 * Review…). The native grid draws the tabs and opens the menu from its
 * `context-menu` event at the point it reports, through `tab-menu-store.ts`;
 * Rename… starts the grid's own in-place editor on the tab
 * (`native_grid_perform` `rename`).
 *
 * `TabMenuHost` draws it once for the whole grid, portaled to
 * `document.body`, as a `GridMenu` (`grid-menu.tsx`: how it sits over the
 * native grid, its keyboard, where the focus goes after). Two items move the
 * keyboard on themselves: the rename editor takes it, the review picker
 * claims it.
 */
import { Component, Show, createEffect, createMemo } from "solid-js";
import { Portal } from "solid-js/web";

import { releaseKeyboardHandoff } from "../../lib/keyboardHandoff";
import { nativeGridPerform } from "../../lib/nativeGrid";
import { copySessionReference } from "../../lib/sessionReference";
import { GridMenu, type GridMenuItem } from "./grid-menu";
import { startReview } from "./review-spawn";
import { closeTabMenu, layoutTab, tabMenu, type TabMenuRequest } from "./tab-menu-store";
import { runtimeLayoutStore } from "../../stores/runtimeLayoutStore";

const TabMenu: Component<{ request: TabMenuRequest; placement: () => string }> = (props) => {
  const pane = () => runtimeLayoutStore.panes[props.request.cellId];
  const tab = () => layoutTab(props.request.cellId, props.request.tabId);
  // A session reference for agent panes, a review for an agent tab that has
  // a session.
  const isAgent = () => {
    const kind = pane()?.kind;
    return kind !== undefined && kind !== "shell" && kind !== "empty";
  };

  const items = createMemo((): GridMenuItem[] => {
    const { cellId, tabId } = props.request;
    const out: GridMenuItem[] = [];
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

  // The tab went away under the menu (closed, moved to another pane).
  createEffect(() => {
    if (!tab()) closeTabMenu();
  });

  return (
    <GridMenu
      x={props.request.x}
      y={props.request.y}
      label="Tab"
      items={items}
      placement={props.placement}
      onClose={closeTabMenu}
      testId="tab-menu"
    />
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
