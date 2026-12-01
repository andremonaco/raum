/**
 * Attribution for sessions Doppel started. A fix it dispatched (or a
 * session started from one of its cards) runs like any other harness
 * session — in the background, as a dock chip, until brought forward — so
 * the chrome that shows the session says where it came from: Doppel's x², flat
 * and still, and "Started by Doppel for: <card title>". No colour; the mark
 * sits next to the harness icon and is the only addition.
 */

import { Component, Show } from "solid-js";

import { type DoppelItem, doppelItemForSession } from "../lib/doppel";
import { DoppelFigure } from "./doppel-figure";

export const doppelAttribution = (item: Pick<DoppelItem, "title">): string =>
  `Started by Doppel for: ${item.title}`;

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
export const DoppelSessionMark: Component<{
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
        <DoppelFigure class="size-3" />
      </span>
    )}
  </Show>
);
