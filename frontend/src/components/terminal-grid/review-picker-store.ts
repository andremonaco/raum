import { createSignal } from "solid-js";

import { type AgentKind } from "../../lib/agentKind";

/**
 * Cross-harness review picker: a review the user asked for (the pane header's
 * review button, the tab menu, or the native grid's `pane-review`) while they
 * choose the reviewer's harness and model. Set by `startReview`, consumed by
 * `<ReviewPickerOverlay>`, which mounts inside the reviewed pane's
 * `LeafFrame` and inherits its container query for sizing.
 *
 * Lifecycle: set by `startReview`, cleared by `clearReviewPicker` — after
 * `spawnReview` spawned the reviewer, or on Cancel / Escape / backdrop click.
 */
export interface PendingReviewPicker {
  /** The reviewed pane: the picker shows over it and the reviewer spawns
   *  next to it. */
  cellId: string;
  /** The session under review. */
  reviewedSessionId: string;
  /** Its harness. The picker defaults the reviewer to a different one. */
  reviewedKind: AgentKind;
}

const [pendingReviewPicker, setPendingReviewPicker] = createSignal<PendingReviewPicker | null>(
  null,
);

export { pendingReviewPicker };

/**
 * Monotonically increasing counter bumped whenever the picker state is
 * mutated (set or cleared). `spawnReview` snapshots this *before*
 * `await invoke("prepare_review")` and re-checks after — if it has
 * advanced, the user has cancelled (or another review superseded this one),
 * and the stale response must NOT spawn a reviewer. Plain mutable state,
 * not a Solid signal: no component renders this value.
 */
let generation = 0;

export function currentGeneration(): number {
  return generation;
}

export function setReviewPickerPending(p: PendingReviewPicker): void {
  generation += 1;
  setPendingReviewPicker(p);
}

export function clearReviewPicker(): void {
  generation += 1;
  setPendingReviewPicker(null);
}
