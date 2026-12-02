/**
 * What the tab menu shows (`tab-menu.tsx`): the native grid draws the tabs
 * and opens the menu from its `context-menu` event (`nativeGrid.ts`).
 *
 * Plain TypeScript (no JSX) so `nativeGrid.ts` can open the menu without
 * importing the component that draws it.
 */
import { createSignal } from "solid-js";

import { runtimeLayoutStore } from "../../stores/runtimeLayoutStore";

export interface TabMenuRequest {
  cellId: string;
  tabId: string;
  /** Window CSS pixels: where the pointer was (the menu's top-left). */
  x: number;
  y: number;
}

const [menu, setMenu] = createSignal<TabMenuRequest | null>(null);

/** The open tab menu, if any. */
export const tabMenu = menu;

/** The layout tab `tabId` of pane `cellId`, or undefined. */
export function layoutTab(cellId: string, tabId: string) {
  return runtimeLayoutStore.panes[cellId]?.tabs.find((tab) => tab.id === tabId);
}

/** Open the tab menu for a tab of a layout pane (one menu at a time). False
 *  when the pane or the tab is not in the layout. */
export function openTabMenu(request: TabMenuRequest): boolean {
  if (!layoutTab(request.cellId, request.tabId)) return false;
  setMenu(request);
  return true;
}

export function closeTabMenu(): void {
  setMenu(null);
}

/** Test hook: close the menu. */
export function __resetTabMenuForTests(): void {
  setMenu(null);
}
