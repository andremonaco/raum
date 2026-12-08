/**
 * Which projects get a named tab in the top row, and which wait in the stack.
 *
 * The top row shows a few "recent" projects as full tabs and collapses the
 * rest of the visible projects into one stack button. The tabs are SLOTS, not
 * a most-recent-first list: a project keeps its position for as long as it
 * stays in the row, and picking a project from the stack replaces the slot
 * that was used longest ago. So the row never reshuffles under the pointer.
 *
 * With at most one project more than there are slots, every project gets a
 * tab in its usual order and there is no stack (a stack of one would only add
 * a click).
 *
 * Slots and their last-use times persist in localStorage so the row comes
 * back the same after a restart. Lives next to `projectVisibility` because it
 * is derived from it.
 */

import { createEffect, createMemo, createRoot, createSignal } from "solid-js";

import { activeProjectSlug, type ProjectListItem } from "./projectStore";
import { visibleProjects } from "./projectVisibility";

/** Named tabs shown beside the stack. */
export const RECENT_SLOTS = 3;

const STORAGE_KEY = "raum.projects.recentSlots";

export interface RecentSlotsState {
  /** Slugs in slot (display) order. */
  slots: string[];
  /** Epoch ms each slug was last made active. */
  lastUsed: Record<string, number>;
}

/**
 * Next slot assignment for the given visible projects and active project.
 * Pure: the same inputs give the same slots.
 */
export function assignRecentSlots(
  prev: RecentSlotsState,
  visible: readonly string[],
  active: string | undefined,
  now: number,
): RecentSlotsState {
  const visibleSet = new Set(visible);
  const lastUsed: Record<string, number> = {};
  for (const slug of visible) {
    const t = prev.lastUsed[slug];
    if (t !== undefined) lastUsed[slug] = t;
  }
  if (active && visibleSet.has(active)) lastUsed[active] = now;

  // No stack needed: every project gets a tab, in the visible order.
  if (visible.length <= RECENT_SLOTS + 1) return { slots: [...visible], lastUsed };

  const slots = prev.slots.filter((slug) => visibleSet.has(slug)).slice(0, RECENT_SLOTS);
  if (active && visibleSet.has(active) && !slots.includes(active)) {
    if (slots.length < RECENT_SLOTS) {
      slots.push(active);
    } else {
      // Replace the slot used longest ago; the active one was just stamped
      // `now`, so it can never be the one evicted.
      let oldest = 0;
      for (let i = 1; i < slots.length; i++) {
        if ((lastUsed[slots[i]!] ?? 0) < (lastUsed[slots[oldest]!] ?? 0)) oldest = i;
      }
      slots[oldest] = active;
    }
  }
  for (const slug of visible) {
    if (slots.length >= RECENT_SLOTS) break;
    if (!slots.includes(slug)) slots.push(slug);
  }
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

const exported = createRoot(() => {
  const [state, setState] = createSignal<RecentSlotsState>(load());

  createEffect(() => {
    const visible = visibleProjects().map((p) => p.slug);
    const active = activeProjectSlug();
    // An empty list is the pre-hydration state, not "every project is gone":
    // keep the persisted slots until the projects have loaded.
    if (visible.length === 0) return;
    const prev = state();
    const next = assignRecentSlots(prev, visible, active, Date.now());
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
    // Before the effect has run for a new visible set, fall back to its head.
    if (slots.length > 0) return slots;
    return visible.slice(0, visible.length <= RECENT_SLOTS + 1 ? visible.length : RECENT_SLOTS);
  });

  /** Visible projects without a tab: the contents of the stack button. */
  const stackedProjects = createMemo<ProjectListItem[]>(() => {
    const shown = new Set(recentProjects().map((p) => p.slug));
    return visibleProjects().filter((p) => !shown.has(p.slug));
  });

  return { recentProjects, stackedProjects };
});

export const recentProjects = exported.recentProjects;
export const stackedProjects = exported.stackedProjects;
