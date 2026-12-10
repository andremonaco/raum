/**
 * How a pull request is summarised in one small mark — the sidebar's worktree
 * row chip and the top bar's per-project PR marks share this vocabulary.
 */

import type { CheckBucket, PullRequest } from "./githubTypes";

/**
 * Suffix after the PR number. Empty when the mark already says everything
 * (green, nothing to report) so a quiet row stays quiet; a run in flight shows
 * `done/total`, failures show the count, a draft says so.
 */
export function prChipLabel(pr: PullRequest): string {
  if (pr.isDraft) return "draft";
  if (pr.reviewDecision === "CHANGES_REQUESTED") return "✗";
  const s = pr.checksSummary;
  if (s.fail > 0) return `✗${s.fail}`;
  if (s.pending > 0) return `${s.pass + s.skipped}/${s.total}`;
  return "";
}

/**
 * Colour of a pull request's number. A pull request is always shown as its
 * number, never as a mark (marks are pipelines), so the number itself carries
 * the state: red when something failed or changes were requested, amber while
 * checks run, dim for a draft, green when GitHub says it can be merged now, and
 * the inherited text colour otherwise (search results carry no merge state).
 */
export function prNumberClass(
  pr: Pick<PullRequest, "isDraft" | "reviewDecision" | "rollup"> &
    Partial<Pick<PullRequest, "mergeStateStatus">>,
): string {
  if (pr.isDraft) return "text-foreground-dim";
  if (pr.reviewDecision === "CHANGES_REQUESTED" || pr.rollup === "fail") return "text-destructive";
  if (pr.rollup === "pending") return "text-warning";
  if (pr.mergeStateStatus === "CLEAN" || pr.mergeStateStatus === "HAS_HOOKS") return "text-success";
  return "";
}

export interface StatusCell {
  bucket: CheckBucket;
  /** Fits a 200px sidebar: `6/10`, `✓`, `blocked`. */
  short: string;
  /** Full sentence for the tooltip. */
  label: string;
  sub: string;
}

/** The three status cells: checks · review · merge. */
export function statusCells(pr: PullRequest): {
  checks: StatusCell;
  review: StatusCell;
  merge: StatusCell;
} {
  const s = pr.checksSummary;
  const checks: StatusCell =
    s.total === 0
      ? { bucket: "skipped", short: "–", label: "No checks", sub: "" }
      : s.fail > 0
        ? {
            bucket: "fail",
            short: `${s.fail}✗`,
            label: `${s.fail} failing`,
            sub: `${s.pass}/${s.total} passed`,
          }
        : s.pending > 0
          ? {
              bucket: "pending",
              short: `${s.pass}/${s.total}`,
              label: `${s.pass}/${s.total} passed`,
              sub: `${s.pending} running`,
            }
          : {
              bucket: "pass",
              short: `${s.pass}/${s.total}`,
              label: `${s.pass}/${s.total} passed`,
              sub: s.skipped > 0 ? `${s.skipped} skipped` : "",
            };

  const review: StatusCell =
    pr.reviewDecision === "APPROVED"
      ? { bucket: "pass", short: "approved", label: "Approved", sub: "" }
      : pr.reviewDecision === "CHANGES_REQUESTED"
        ? { bucket: "fail", short: "changes", label: "Changes requested", sub: "" }
        : pr.reviewDecision === "REVIEW_REQUIRED"
          ? { bucket: "pending", short: "review", label: "Review required", sub: "" }
          : { bucket: "skipped", short: "–", label: "No review needed", sub: "" };

  let merge: StatusCell;
  switch (pr.mergeStateStatus) {
    case "CLEAN":
    case "HAS_HOOKS":
      merge = { bucket: "pass", short: "ready", label: "Ready to merge", sub: "" };
      break;
    case "DIRTY":
      merge = {
        bucket: "fail",
        short: "conflicts",
        label: "Conflicts",
        sub: `rebase onto ${pr.baseRefName}`,
      };
      break;
    case "BEHIND":
      merge = {
        bucket: "pending",
        short: "behind",
        label: `Behind ${pr.baseRefName}`,
        sub: "update branch",
      };
      break;
    case "BLOCKED":
      merge = {
        bucket: "pending",
        short: "blocked",
        label: "Blocked",
        sub: "by branch protection",
      };
      break;
    case "DRAFT":
      merge = { bucket: "skipped", short: "draft", label: "Draft", sub: "" };
      break;
    case "UNSTABLE":
      merge = { bucket: "pending", short: "waiting", label: "Waiting on checks", sub: "" };
      break;
    default:
      merge = { bucket: "skipped", short: "?", label: "State unknown", sub: "" };
  }
  return { checks, review, merge };
}

/**
 * What a pull request mark stands for, spelled out for its tooltip: the title
 * line, then one line each for checks, review and merge.
 */
export function prSummaryLines(pr: PullRequest): string[] {
  const cells = statusCells(pr);
  const withSub = (cell: StatusCell) =>
    cell.sub ? `${cell.label} \u00b7 ${cell.sub}` : cell.label;
  return [
    `#${pr.number} ${pr.title}${pr.isDraft ? " (draft)" : ""}`,
    `Checks: ${withSub(cells.checks)}`,
    `Review: ${withSub(cells.review)}`,
    `Merge: ${withSub(cells.merge)}`,
  ];
}
