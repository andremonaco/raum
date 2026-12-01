/**
 * Attribution for sessions Doppel started. A fix it dispatched (or a
 * session started from one of its cards) runs like any other harness
 * session — in the background, as a dock chip, until brought forward — so
 * the chrome that shows the session says where it came from: a small
 * monochrome mark and "Started by Doppel for: <card title>". No colour; the
 * mark sits next to the harness icon and is the only addition.
 */

import { Component, Show } from "solid-js";

import { type DoppelItem, doppelItemForSession } from "../lib/doppel";

export const doppelAttribution = (item: Pick<DoppelItem, "title">): string =>
  `Started by Doppel for: ${item.title}`;

/** Two overlapping rings: the double. */
export const DoppelGlyph: Component<{ class?: string }> = (p) => (
  <svg
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.5"
    class={p.class ?? "size-2.5"}
    aria-hidden="true"
  >
    <circle cx="6" cy="8" r="4" />
    <circle cx="10" cy="8" r="4" />
  </svg>
);

/** The Doppel item behind any of `sessionIds`, if Doppel started one. */
export function doppelItemForSessions(
  sessionIds: readonly (string | null | undefined)[],
): DoppelItem | undefined {
  for (const id of sessionIds) {
    const bound = doppelItemForSession(id);
    if (bound) return bound.item;
  }
  return undefined;
}

/**
 * The mark for a session Doppel started (`item` from
 * {@link doppelItemForSessions}); nothing when `item` is undefined.
 * `titled` puts the attribution in a native tooltip — leave it off where the
 * surrounding chrome already has a tooltip that carries the line.
 */
export const DoppelMark: Component<{
  item: DoppelItem | undefined;
  titled?: boolean;
  class?: string;
}> = (p) => (
  <Show when={p.item}>
    {(i) => (
      <span
        class={`flex shrink-0 items-center text-muted-foreground ${p.class ?? ""}`}
        title={p.titled ? doppelAttribution(i()) : undefined}
        aria-label={doppelAttribution(i())}
        role="img"
        data-testid="doppel-mark"
      >
        <DoppelGlyph />
      </span>
    )}
  </Show>
);
