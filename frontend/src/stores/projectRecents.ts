/**
 * Which projects get a named tab in the top row, and which wait in the stack.
 *
 * Every visible project gets a tab while the row has room for them all. Only
 * when it has not do the tabs that do not fit collapse into one stack button.
 * The top row measures that room (`setTabRoom`): the width it has and the
 * width each project's tab takes, so a long name costs more than a short one.
 *
 * The tabs are SLOTS, not a most-recent-first list: a project keeps its
 * position for as long as it stays in the row, and picking a project from the
 * stack takes the place of the tab that was used longest ago. When the row
 * narrows, the tabs used longest ago move into the stack; when it widens, the
 * stacked projects come back, in their usual order. So the row never
 * reshuffles under the pointer.
 *
 * Slots and their last-use times persist in localStorage so the row comes
 * back the same after a restart. Lives next to `projectVisibility` because it
 * is derived from it.
 */

import { createEffect, createMemo, createRoot, createSignal } from "solid-js";

import { activeProjectSlug, type ProjectListItem } from "./projectStore";
import { visibleProjects } from "./projectVisibility";

const STORAGE_KEY = "raum.projects.recentSlots";

export interface RecentSlotsState {
  /** Slugs in slot (display) order. */
  slots: string[];
  /** Epoch ms each slug was last made active. */
  lastUsed: Record<string, number>;
}

/** The room the top row has for project tabs, as it measured it. */
export interface TabRoom {
  /** Width for the tabs and, when there is one, the stack button, in px. */
  width: number;
  /** Width each project's tab takes, the gap after it included, by slug. */
  tabWidths: Readonly<Record<string, number>>;
  /** Width the stack button takes, its margin and gap included. */
  stackWidth: number;
}

/** Whether these tabs, and the stack when `stacked`, fit in the room. */
export function fitsRoom(room: TabRoom, tabs: readonly string[], stacked: boolean): boolean {
  // A project the row has not measured yet (it was added a moment ago) is
  // counted as wide as the widest tab, so it never squeezes in by mistake.
  const unknown = Math.max(0, ...Object.values(room.tabWidths));
  let total = stacked ? room.stackWidth : 0;
  for (const slug of tabs) total += room.tabWidths[slug] ?? unknown;
  return total <= room.width;
}

/**
 * Next slot assignment for the given visible projects, active project and
 * room. Pure: the same inputs give the same slots.
 */
export function assignRecentSlots(
  prev: RecentSlotsState,
  visible: readonly string[],
  active: string | undefined,
  now: number,
  room: TabRoom,
): RecentSlotsState {
  const visibleSet = new Set(visible);
  const lastUsed: Record<string, number> = {};
  for (const slug of visible) {
    const t = prev.lastUsed[slug];
    if (t !== undefined) lastUsed[slug] = t;
  }
  const current = active && visibleSet.has(active) ? active : undefined;
  if (current) lastUsed[current] = now;

  // Room for every project: each gets a tab, in the visible order, and there
  // is no stack.
  if (fitsRoom(room, visible, false)) return { slots: [...visible], lastUsed };

  const slots = prev.slots.filter((slug) => visibleSet.has(slug));
  // A project picked from the stack takes the place of the first tab given
  // up for it, rather than joining at the end.
  let incoming = current && !slots.includes(current) ? current : undefined;
  if (incoming) slots.push(incoming);

  // Too many tabs: give up the one used longest ago until the rest fit. The
  // active project was just stamped `now`, and is skipped anyway, so it keeps
  // its tab even when nothing fits beside it.
  while (slots.length > 1 && !fitsRoom(room, slots, true)) {
    let oldest = -1;
    for (let i = 0; i < slots.length; i++) {
      if (slots[i] === current) continue;
      if (oldest === -1 || (lastUsed[slots[i]!] ?? 0) < (lastUsed[slots[oldest]!] ?? 0)) {
        oldest = i;
      }
    }
    if (oldest === -1) break;
    if (incoming) {
      // `incoming` is the active project, last in the list, so `oldest` is
      // before it: move it there.
      slots[oldest] = incoming;
      slots.pop();
      incoming = undefined;
    } else {
      slots.splice(oldest, 1);
    }
  }

  // Room left: stacked projects get a tab again, in their usual order.
  for (const slug of visible) {
    if (!slots.includes(slug) && fitsRoom(room, [...slots, slug], true)) slots.push(slug);
  }
  // Always at least one tab, even in a row too narrow for it.
  if (slots.length === 0 && visible.length > 0) slots.push(visible[0]!);
  return { slots, lastUsed };
}

function load(): RecentSlotsState {
  try {
    const raw = globalThis.localStorage?.getItem(STORAGE_KEY);
    if (!raw) return { slots: [], lastUsed: {} };
    const parsed = JSON.parse(raw) as Partial<RecentSlotsState>;
    const slots = Array.isArray(parsed.slots)
      ? parsed.slots.filter((s): s is string => typeof s === "string")
      : [];
    const lastUsed: Record<string, number> = {};
    if (parsed.lastUsed && typeof parsed.lastUsed === "object") {
      for (const [slug, t] of Object.entries(parsed.lastUsed)) {
        if (typeof t === "number") lastUsed[slug] = t;
      }
    }
    return { slots, lastUsed };
  } catch {
    return { slots: [], lastUsed: {} };
  }
}

function save(state: RecentSlotsState): void {
  try {
    globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify(state));
  } catch {
    // Storage unavailable: the row still works, it just starts fresh next launch.
  }
}

function sameRoom(a: TabRoom | undefined, b: TabRoom | undefined): boolean {
  if (a === b) return true;
  if (!a || !b || a.width !== b.width || a.stackWidth !== b.stackWidth) return false;
  const keys = Object.keys(a.tabWidths);
  if (keys.length !== Object.keys(b.tabWidths).length) return false;
  return keys.every((slug) => a.tabWidths[slug] === b.tabWidths[slug]);
}

const exported = createRoot(() => {
  const [state, setState] = createSignal<RecentSlotsState>(load());
  // Unknown until the top row has been laid out and measured it.
  const [room, setRoom] = createSignal<TabRoom | undefined>(undefined, { equals: sameRoom });

  createEffect(() => {
    const visible = visibleProjects().map((p) => p.slug);
    const active = activeProjectSlug();
    const currentRoom = room();
    // An empty list is the pre-hydration state, not "every project is gone",
    // and without a measured room there is nothing to fit the tabs to: keep
    // the persisted slots until both are known.
    if (visible.length === 0 || !currentRoom) return;
    const prev = state();
    const next = assignRecentSlots(prev, visible, active, Date.now(), currentRoom);
    const slotsChanged =
      next.slots.length !== prev.slots.length || next.slots.some((s, i) => s !== prev.slots[i]);
    if (!slotsChanged && (!active || prev.lastUsed[active] !== undefined)) {
      // Same row, known project: only the timestamp moved. Record it without
      // notifying readers of the slot order.
      prev.lastUsed = next.lastUsed;
      save(prev);
      return;
    }
    setState(next);
    save(next);
  });

  /** Projects shown as named tabs, in slot order. */
  const recentProjects = createMemo<ProjectListItem[]>(() => {
    const visible = visibleProjects();
    const bySlug = new Map(visible.map((p) => [p.slug, p]));
    const slots = state()
      .slots.map((slug) => bySlug.get(slug))
      .filter((p): p is ProjectListItem => p !== undefined);
    // Before the first assignment, show every project: the row measures
    // itself within the frame and trims what does not fit.
    return slots.length > 0 ? slots : visible;
  });

  /** Visible projects without a tab: the contents of the stack button. */
  const stackedProjects = createMemo<ProjectListItem[]>(() => {
    const shown = new Set(recentProjects().map((p) => p.slug));
    return visibleProjects().filter((p) => !shown.has(p.slug));
  });

  return { recentProjects, stackedProjects, setTabRoom: setRoom };
});

export const recentProjects = exported.recentProjects;
export const stackedProjects = exported.stackedProjects;
/** Called by the top row whenever the room for its tabs changes. */
export const setTabRoom = (room: TabRoom): void => {
  exported.setTabRoom(() => room);
};
