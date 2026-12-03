/**
 * The active project's status, carried by its tab in the top row:
 *
 *   • `ProjectDiffBar` — the uncommitted churn of every worktree of the
 *     project in one monochrome bar.
 *   • `ProjectDeployMarks` — one square per deployment environment.
 *   • `ProjectPulls` — the number of every pull request open on one of the
 *     project's worktrees, coloured when it needs attention. Hovering one
 *     spells out its checks, review and merge state; clicking it opens that
 *     worktree's GitHub view.
 *
 * Squares are pipelines, numbers are pull requests — sessions are the sidebar
 * tree's job. All three read state that streams only for the active project,
 * so the top row renders them for that tab alone.
 */

import { Component, For, Show, createMemo } from "solid-js";

import { focusWorktree } from "../lib/githubAttention";
import type { PullRequest } from "../lib/githubTypes";
import { prNumberClass, prSummaryLines } from "../lib/prChip";
import { envDotsForProject, prForPath } from "../stores/githubStore";
import { gateBlocker, gateForPath } from "../stores/reviewGateStore";
import { worktreeStatusByPath, worktreesByProject } from "../stores/worktreeStore";
import { DeployMarks } from "./sidebar/deploy-marks";
import { DiffBar } from "./sidebar/diff-bar";
import { Tooltip, TooltipContent, TooltipPortal, TooltipTrigger } from "./ui/tooltip";

export const ProjectDiffBar: Component<{ projectSlug: string }> = (props) => {
  const totals = createMemo(() => {
    const statuses = worktreeStatusByPath();
    let insertions = 0;
    let deletions = 0;
    for (const wt of worktreesByProject()[props.projectSlug] ?? []) {
      insertions += statuses[wt.path]?.insertions ?? 0;
      deletions += statuses[wt.path]?.deletions ?? 0;
    }
    return { insertions, deletions };
  });
  return (
    <DiffBar
      insertions={totals().insertions}
      deletions={totals().deletions}
      width={44}
      label="Uncommitted changes in all worktrees"
      tooltipOnly
    />
  );
};

export const ProjectDeployMarks: Component<{ projectSlug: string }> = (props) => (
  <DeployMarks envs={envDotsForProject(props.projectSlug)} />
);

export const ProjectPulls: Component<{ projectSlug: string }> = (props) => {
  const pulls = createMemo(() => {
    const out: { path: string; branch: string | null; pr: PullRequest }[] = [];
    for (const wt of worktreesByProject()[props.projectSlug] ?? []) {
      const entry = prForPath(wt.path);
      if (entry?.available === true && entry.pr) {
        out.push({ path: wt.path, branch: wt.branch, pr: entry.pr });
      }
    }
    return out;
  });
  return (
    <Show when={pulls().length > 0}>
      <span class="flex shrink-0 items-center gap-0.5" role="group" aria-label="Pull requests">
        <For each={pulls()}>
          {(entry) => (
            <Tooltip placement="bottom">
              <TooltipTrigger
                as="button"
                type="button"
                class={`focus-ring flex h-5 items-center rounded-[4px] px-1 font-mono text-[10px] tabular-nums text-foreground-subtle transition-colors duration-150 hover:bg-hover hover:text-foreground ${prNumberClass(entry.pr)}`}
                aria-label={`Pull request #${entry.pr.number}: open its GitHub view`}
                onClick={(e: MouseEvent) => {
                  e.stopPropagation();
                  focusWorktree(props.projectSlug, entry.path, "github");
                }}
              >
                #{entry.pr.number}
              </TooltipTrigger>
              <TooltipPortal>
                <TooltipContent class="flex flex-col gap-0.5 text-left">
                  <For
                    each={prSummaryLines(
                      entry.pr,
                      gateBlocker(entry.pr, gateForPath(entry.path, entry.pr.number)),
                    )}
                  >
                    {(line, i) => (
                      <span
                        classList={{ "font-medium": i() === 0, "text-muted-foreground": i() > 0 }}
                      >
                        {line}
                      </span>
                    )}
                  </For>
                  <Show when={entry.branch}>
                    <span class="font-mono text-[10px] text-muted-foreground">{entry.branch}</span>
                  </Show>
                </TooltipContent>
              </TooltipPortal>
            </Tooltip>
          )}
        </For>
      </span>
    </Show>
  );
};
