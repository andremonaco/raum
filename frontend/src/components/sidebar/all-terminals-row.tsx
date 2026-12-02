/**
 * §9 — the "All worktrees" row.
 *
 * First row of the session tree in a project with more than one worktree. It
 * stands for "every terminal of this project, across every worktree":
 * clicking switches the sidebar scope back to `all`, which drops the
 * worktree-level prune in the terminal grid. Carries the same quiet fill as
 * an open worktree row while that scope is active.
 */

import { Component } from "solid-js";
import { ALL_WORKTREES_SCOPE } from "../../stores/worktreeStore";
import { activateView } from "../../lib/viewActivation";
import type { AllTerminalsRowProps } from "./types";

export const AllTerminalsRow: Component<AllTerminalsRowProps> = (rowProps) => (
  <li class="select-none">
    <button
      type="button"
      class="focus-ring flex h-7 w-full items-center rounded-lg px-2 text-left text-[11px] transition-colors duration-150"
      classList={{
        "bg-hover text-foreground": rowProps.isActive,
        "text-foreground-subtle hover:bg-hover hover:text-foreground": !rowProps.isActive,
      }}
      aria-current={rowProps.isActive ? "true" : undefined}
      title={`Show the terminals of every worktree in ${rowProps.projectName}`}
      onClick={() =>
        // Explicit All Worktrees — distinct from an omitted scope, which
        // would restore whatever the project last had selected.
        activateView({
          projectSlug: rowProps.projectSlug,
          scope: ALL_WORKTREES_SCOPE,
          source: "mouse",
        })
      }
    >
      <span class="truncate">All worktrees</span>
    </button>
  </li>
);
