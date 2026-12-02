/**
 * Monochrome diffstat bar: one bright segment for insertions, one dim segment
 * for deletions, split in proportion. The numbers replace the bar while it —
 * or an ancestor carrying `diff-bar-host` — is hovered (see `.diff-bar` in
 * `styles.css`), so a quiet row stays a shape until someone asks for figures.
 *
 * Renders nothing when there is no churn.
 */

import { Component, Show, createMemo } from "solid-js";

import { Hint } from "../ui/hint";

/** Narrowest a non-empty segment may get, so a 1-line change stays visible. */
const MIN_SEGMENT_PX = 3;

/** Pixel widths of the two segments for a bar `width` px wide. */
export function diffBarSegments(
  insertions: number,
  deletions: number,
  width: number,
): { ins: number; del: number } {
  const total = insertions + deletions;
  if (total <= 0) return { ins: 0, del: 0 };
  if (deletions <= 0) return { ins: width, del: 0 };
  if (insertions <= 0) return { ins: 0, del: width };
  const ins = Math.min(
    width - MIN_SEGMENT_PX,
    Math.max(MIN_SEGMENT_PX, Math.round((width * insertions) / total)),
  );
  return { ins, del: width - ins };
}

export const DiffBar: Component<{
  insertions: number;
  deletions: number;
  /** Total bar width in px (segments + the 2px gap between them). */
  width?: number;
  /** What the churn is of, for the tooltip: "Uncommitted changes". */
  label: string;
  class?: string;
}> = (props) => {
  const segments = createMemo(() =>
    diffBarSegments(props.insertions, props.deletions, (props.width ?? 28) - 2),
  );
  const figures = () => `+${props.insertions} −${props.deletions}`;
  return (
    <Show when={props.insertions > 0 || props.deletions > 0}>
      <Hint
        label={`${props.label}: ${props.insertions} added, ${props.deletions} removed`}
        class={`diff-bar font-mono text-[10px] tabular-nums text-foreground-subtle ${props.class ?? ""}`}
      >
        <span class="diff-bar-track" aria-hidden="true">
          <Show when={segments().ins > 0}>
            <i class="bg-foreground/85" style={{ width: `${segments().ins}px` }} />
          </Show>
          <Show when={segments().del > 0}>
            <i class="bg-foreground/30" style={{ width: `${segments().del}px` }} />
          </Show>
        </span>
        <span class="diff-bar-nums">{figures()}</span>
      </Hint>
    </Show>
  );
};
