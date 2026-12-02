/**
 * §4 — the detail section's header: the open view's name, an optional `meta`
 * (the Changes view's diffstat bar), and the views (Changes / History / Files
 * / GitHub) as a row of icon tabs on the right. The worktree's name is not
 * repeated here — the open row in the tree above already says which one it is.
 *
 * Built to the pane header's metrics so the detail lines up with the grid: a
 * 32px row, 22px tabs with the pane tab's radius, and the same quiet selected
 * fill for the active one. Labels are exposed as tooltip + `aria-label`.
 *
 * Restraint rule: the only active emphasis is that neutral fill. No accent
 * hue, stripe, or glow.
 *
 * Keyboard: ArrowLeft/ArrowRight roving-tabindex `move()`, with
 * `aria-selected` + `role="tab"`.
 */

import { Component, For, createMemo } from "solid-js";
import { Dynamic } from "solid-js/web";

import type { ViewTabBarProps } from "./types";

export const ViewTabBar: Component<ViewTabBarProps> = (props) => {
  // Roving move: wrap-around step through the tab list. Identical semantics to
  // the retired SegmentedSwitcher so muscle memory carries over.
  const move = (dir: 1 | -1) => {
    const idx = props.tabs.findIndex((t) => t.id === props.active);
    const next = props.tabs[(idx + dir + props.tabs.length) % props.tabs.length];
    if (next) props.onChange(next.id);
  };

  const activeLabel = createMemo(() => props.tabs.find((t) => t.id === props.active)?.label ?? "");

  return (
    // `sticky top-0` pins the bar to the top of the detail section's single
    // scroll viewport so it never scrolls away (§8). The fill is the app
    // canvas, masking the rows scrolling beneath it.
    <div class="@container sticky top-0 z-10 flex h-8 shrink-0 items-center gap-2 bg-canvas ps-3">
      <div class="flex min-w-0 flex-1 items-center gap-2">
        <span class="truncate text-[11px] font-medium text-foreground">{activeLabel()}</span>
        <div class="hidden shrink-0 @min-[15rem]:flex">{props.meta}</div>
      </div>
      <div
        role="tablist"
        aria-label="Worktree views"
        class="flex shrink-0 items-center gap-0.5"
        onKeyDown={(e) => {
          if (e.key === "ArrowRight") {
            e.preventDefault();
            move(1);
          } else if (e.key === "ArrowLeft") {
            e.preventDefault();
            move(-1);
          }
        }}
      >
        <For each={props.tabs}>
          {(t) => (
            <button
              type="button"
              role="tab"
              aria-selected={props.active === t.id}
              aria-label={t.label}
              title={t.label}
              tabIndex={props.active === t.id ? 0 : -1}
              class="focus-ring flex size-[22px] items-center justify-center rounded-md transition-colors duration-150 @min-[12rem]:w-[26px]"
              classList={{
                "bg-selected text-foreground": props.active === t.id,
                "text-foreground-dim hover:bg-hover hover:text-foreground": props.active !== t.id,
              }}
              onClick={() => props.onChange(t.id)}
            >
              <Dynamic component={t.icon} class="size-3.5" />
            </button>
          )}
        </For>
      </div>
    </div>
  );
};
