/**
 * The GitHub view of an open worktree tab.
 *
 * Top to bottom: the repo's deployments, one line per environment; this
 * branch's own pull request — title, one line each for
 * checks, review, merge and the review gate (a mark and the state in words),
 * and the merge button — then the repo-wide sections: other pull requests
 * and releases. Each section is a single header line carrying a
 * summary, and detail (the checks by workflow, the gate's reviewers) sits
 * behind the line it belongs to, so the view stays a short list until
 * something is opened or needs acting on.
 *
 * Restraint: the only semantic colour is the 6px status mark. Nothing fills,
 * stripes or glows. Like the other views this renders flat into the worktree
 * tab's single Scrollable — no inner scroll container.
 */

import { prNumberClass, statusCells, type StatusCell as Cell } from "../../lib/prChip";
import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  lazy,
  onCleanup,
  Suspense,
  type ComponentProps,
  type JSX,
} from "solid-js";
import { openUrl } from "@tauri-apps/plugin-opener";

import {
  deploymentsForProject,
  formatAge,
  prForPath,
  prsForProject,
  releasesForProject,
} from "../../stores/githubStore";
import {
  gateActive,
  gateBlocker,
  gateBucket,
  gateForPath,
  gateForPr,
  gateLabel,
  gateLog,
  rerunGate,
  reviewerBucket,
  skipGate,
} from "../../stores/reviewGateStore";
import { bucketDotClass } from "../../lib/githubAttention";
import type {
  Check,
  CheckBucket,
  DeploymentEnv,
  MergeStateStatus,
  PullRequest,
  PullRequestSummary,
  Release,
  ReviewGate,
  ReviewerRun,
} from "../../lib/githubTypes";
import { ChevronDownIcon, ChevronRightIcon, LoaderIcon } from "../icons";
import { Tooltip, TooltipContent, TooltipPortal, TooltipTrigger } from "../ui/tooltip";
import type { GithubViewProps } from "./types";

const MergePrSheet = lazy(() =>
  import("../merge-pr-sheet").then((m) => ({ default: m.MergePrSheet })),
);
const DeleteWorktreeModal = lazy(() =>
  import("../delete-worktree-modal").then((m) => ({ default: m.DeleteWorktreeModal })),
);

/**
 * GitHub mark for the tab bar. The other three tabs are stroke glyphs about
 * git (branch, clock, folder); a second branch-like glyph read as a duplicate,
 * so this one is the filled octocat silhouette — unmistakably "the hosted
 * side" rather than another local view.
 */
export const GithubMarkIcon = (props: ComponentProps<"svg">) => (
  <svg
    xmlns="http://www.w3.org/2000/svg"
    viewBox="0 0 16 16"
    fill="currentColor"
    aria-hidden="true"
    {...props}
  >
    <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0 0 16 8c0-4.42-3.58-8-8-8z" />
  </svg>
);

/* ---------- derived state ---------- */

/** Only these two let GitHub merge right now. */
function mergeableNow(state: MergeStateStatus): boolean {
  return state === "CLEAN" || state === "HAS_HOOKS";
}

/**
 * What the primary button says, what its tooltip explains, and whether it may
 * be pressed. `gate` is the review gate's objection, if it has one: it
 * outranks "mergeable" and "auto-merge" alike, because a PR is only mergeable
 * after the gate — queueing the merge for later would merge around it.
 */
function mergeAction(
  pr: PullRequest,
  gate: string | null,
): { label: string; hint: string; disabled: boolean } {
  if (pr.mergeStateStatus === "DIRTY") {
    return { label: "Conflicts", hint: `Rebase onto ${pr.baseRefName} first`, disabled: true };
  }
  if (pr.isDraft || pr.mergeStateStatus === "DRAFT") {
    return { label: "Draft", hint: "Mark the pull request ready for review first", disabled: true };
  }
  if (gate) {
    return { label: "Review gate", hint: gate, disabled: true };
  }
  if (mergeableNow(pr.mergeStateStatus)) {
    return { label: "Merge", hint: "Merge this pull request now", disabled: false };
  }
  if (pr.checksSummary.pending > 0) {
    return {
      label: "Auto-merge",
      hint: "Queue the merge for when every check passes",
      disabled: false,
    };
  }
  return { label: "Blocked", hint: "Branch protection is blocking the merge", disabled: true };
}

const WORST: CheckBucket[] = ["fail", "pending", "cancelled", "pass", "skipped"];
function worst(buckets: CheckBucket[]): CheckBucket {
  for (const b of WORST) if (buckets.includes(b)) return b;
  return "skipped";
}

interface CheckGroup {
  name: string;
  bucket: CheckBucket;
  checks: Check[];
  /** Longest single job, as the group's "how long did this take". */
  duration: string;
  /** Groups with something to look at start open; all-green ones start shut. */
  openByDefault: boolean;
}

/** Group checks by workflow; status contexts without one share a group. */
function groupChecks(checks: Check[]): CheckGroup[] {
  const byName = new Map<string, Check[]>();
  for (const c of checks) {
    const key = c.workflow ?? "Status checks";
    const list = byName.get(key) ?? [];
    list.push(c);
    byName.set(key, list);
  }
  const groups: CheckGroup[] = [];
  for (const [name, list] of byName) {
    const bucket = worst(list.map((c) => c.bucket));
    const longest = Math.max(0, ...list.map(durationSeconds));
    groups.push({
      name,
      bucket,
      checks: list,
      duration: formatSeconds(longest),
      openByDefault: bucket === "fail" || bucket === "pending" || bucket === "cancelled",
    });
  }
  // Same order as the rows: anything alarming first, green last.
  groups.sort((a, b) => WORST.indexOf(a.bucket) - WORST.indexOf(b.bucket));
  return groups;
}

function durationSeconds(check: Check): number {
  if (!check.startedAt) return 0;
  const end = check.completedAt ? Date.parse(check.completedAt) : Date.now();
  const s = Math.floor((end - Date.parse(check.startedAt)) / 1000);
  return Number.isNaN(s) || s < 0 ? 0 : s;
}

function formatSeconds(seconds: number): string {
  if (seconds <= 0) return "";
  if (seconds < 60) return `${seconds}s`;
  return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

/** Run duration as `1m 20s`, or the skip word when there is no span. */
function checkDuration(check: Check): string {
  if (check.bucket === "skipped") return "skipped";
  if (check.bucket === "cancelled") return "cancelled";
  if (check.bucket === "pending" && !check.startedAt) return "queued";
  return formatSeconds(durationSeconds(check));
}

const openExternal = (url: string | null): void => {
  if (!url) return;
  void openUrl(url).catch((e) => console.warn("[github] openUrl failed", e));
};

/* ---------- small pieces ---------- */

/** Status mark: a 6px square, or a spinner while something is still running. */
const Mark: Component<{ bucket: CheckBucket }> = (p) => (
  <Show
    when={p.bucket === "pending"}
    fallback={<span class={`size-1.5 shrink-0 rounded-[2px] ${bucketDotClass(p.bucket)}`} />}
  >
    <LoaderIcon class="size-2.5 shrink-0 animate-spin text-warning" />
  </Show>
);

const Chevron: Component<{ open: boolean }> = (p) => (
  <Show when={p.open} fallback={<ChevronRightIcon class="size-3 shrink-0 text-foreground-dim" />}>
    <ChevronDownIcon class="size-3 shrink-0 text-foreground-dim" />
  </Show>
);

/** A fold whose default depends on the data until the user has a say. */
function createFold(byDefault: () => boolean): [() => boolean, () => void] {
  const [choice, setChoice] = createSignal<boolean | null>(null);
  const open = () => choice() ?? byDefault();
  return [open, () => setChoice(!open())];
}

/**
 * A section of the view: one header line — title left, a summary of what is
 * inside on the right — that folds its body. Everything below the pull request
 * is one of these, so the view is a short list of lines until one is opened.
 */
const Section: Component<{
  title: string;
  summary?: JSX.Element;
  openByDefault: boolean;
  children: JSX.Element;
}> = (p) => {
  const [open, toggle] = createFold(() => p.openByDefault);
  return (
    <section class="px-1">
      <button
        type="button"
        class="focus-ring flex h-7 w-full items-center gap-2 rounded-lg px-2 text-left hover:bg-hover"
        aria-expanded={open()}
        onClick={toggle}
      >
        <Chevron open={open()} />
        <span class="shrink-0 text-[11px] font-medium text-foreground-subtle">{p.title}</span>
        <span class="ml-auto flex min-w-0 items-center gap-1.5 font-mono text-[10px] text-foreground-dim">
          {p.summary}
        </span>
      </button>
      <Show when={open()}>{p.children}</Show>
    </section>
  );
};

/**
 * One line of a pull request's state: what it is about, a mark, and the state
 * in words. With `onToggle` the line folds the detail behind it (the checks,
 * the gate's reviewers).
 */
const StatusRow: Component<{
  title: string;
  cell: Cell;
  open?: boolean;
  onToggle?: () => void;
}> = (p) => {
  const body = () => (
    <>
      <Show when={p.onToggle} fallback={<span class="size-3 shrink-0" aria-hidden="true" />}>
        <Chevron open={p.open === true} />
      </Show>
      <span class="w-11 shrink-0 text-foreground-dim">{p.title}</span>
      <Mark bucket={p.cell.bucket} />
      <span class="min-w-0 truncate text-foreground-subtle">{p.cell.label}</span>
      <Show when={p.cell.sub}>
        <span class="ml-auto min-w-0 truncate text-[10px] text-foreground-dim">{p.cell.sub}</span>
      </Show>
    </>
  );
  const cls = "flex h-6 w-full items-center gap-2 rounded-md px-2 text-left text-[11px]";
  return (
    <Show when={p.onToggle} fallback={<div class={cls}>{body()}</div>}>
      <button
        type="button"
        class={`focus-ring hover:bg-hover ${cls}`}
        aria-expanded={p.open}
        onClick={() => p.onToggle?.()}
      >
        {body()}
      </button>
    </Show>
  );
};

/** A clickable leaf row: mark, name, dim detail, right-aligned trailing text. */
const Row: Component<{
  bucket?: CheckBucket;
  name: string;
  detail?: string;
  trailing: string;
  url: string | null;
  /** Sits one level deeper (a job under its workflow). */
  deep?: boolean;
  /** Sits at the view's edge, not under a section header. */
  flush?: boolean;
  /** Native tooltip; defaults to the name so a truncated row is still readable. */
  hint?: string;
}> = (p) => (
  <button
    type="button"
    class="focus-ring flex h-6 w-full items-center gap-2 rounded-md pr-2 text-left text-[11px] hover:bg-hover disabled:cursor-default"
    classList={{ "pl-12": p.deep, "pl-2": p.flush, "pl-7": !p.deep && !p.flush }}
    disabled={!p.url}
    title={p.hint ?? p.name}
    onClick={() => openExternal(p.url)}
  >
    <Show when={p.bucket}>{(b) => <Mark bucket={b()} />}</Show>
    <span
      class="min-w-0 truncate"
      classList={{ "text-foreground-subtle": !!p.bucket, "text-foreground-dim": !p.bucket }}
    >
      {p.name}
    </span>
    <Show when={p.detail}>
      <span class="min-w-0 truncate text-foreground-dim">{p.detail}</span>
    </Show>
    <span class="ml-auto shrink-0 font-mono text-[10px] tabular-nums text-foreground-dim">
      {p.trailing}
    </span>
  </button>
);

/* ---------- checks ---------- */

/** One workflow: a line that folds its jobs. */
const CheckGroupRow: Component<{ group: CheckGroup }> = (p) => {
  const [open, toggle] = createFold(() => p.group.openByDefault);
  return (
    <li>
      <button
        type="button"
        class="focus-ring flex h-6 w-full items-center gap-2 rounded-md pl-7 pr-2 text-left text-[11px] hover:bg-hover"
        aria-expanded={open()}
        title={`${p.group.name} · ${p.group.checks.length} job${p.group.checks.length === 1 ? "" : "s"}`}
        onClick={toggle}
      >
        <Chevron open={open()} />
        <Mark bucket={p.group.bucket} />
        <span class="min-w-0 truncate text-foreground-subtle">{p.group.name}</span>
        <span class="ml-auto shrink-0 font-mono text-[10px] tabular-nums text-foreground-dim">
          {p.group.duration}
        </span>
      </button>
      <Show when={open()}>
        <ul class="flex flex-col">
          <For each={p.group.checks}>
            {(check) => (
              <li>
                <Row
                  bucket={check.bucket}
                  name={check.name}
                  detail={check.workflow ? undefined : (check.description ?? undefined)}
                  trailing={checkDuration(check)}
                  url={check.url}
                  deep
                />
              </li>
            )}
          </For>
        </ul>
      </Show>
    </li>
  );
};

/* ---------- review gate ---------- */

function reviewerDuration(run: ReviewerRun): string {
  if (run.status === "queued") return "queued";
  if (run.startedAt === null) return "";
  const end = run.finishedAt ?? Date.now();
  return formatSeconds(Math.max(0, Math.floor((end - run.startedAt) / 1000)));
}

/** Only the end of a transcript is worth the sidebar's width. */
const LOG_LINES = 80;

/**
 * One reviewer of the gate. It runs in the background, not in a pane, so its
 * transcript is what unfolds here — re-read every few seconds while it runs.
 */
const ReviewerRow: Component<{ path: string; number: number; run: ReviewerRun }> = (p) => {
  const [open, setOpen] = createSignal(false);
  const [log, setLog] = createSignal<string | null>(null);
  const load = () => {
    void gateLog(p.path, p.run.id, p.number)
      .then((text) => setLog(text.trimEnd().split("\n").slice(-LOG_LINES).join("\n")))
      .catch(() => setLog(""));
  };
  createEffect(() => {
    if (!open()) return;
    // Tracked: a status change means the transcript moved on.
    const running = p.run.status === "running";
    load();
    if (!running) return;
    const timer = window.setInterval(load, 3000);
    onCleanup(() => window.clearInterval(timer));
  });
  return (
    <li>
      <button
        type="button"
        class="focus-ring flex h-6 w-full items-center gap-2 rounded-md pl-7 pr-2 text-left text-[11px] hover:bg-hover"
        aria-expanded={open()}
        title={`${p.run.label} · ${p.run.status}${p.run.detail ? `\n${p.run.detail}` : ""}\n${p.run.logPath}`}
        onClick={() => setOpen(!open())}
      >
        <Chevron open={open()} />
        <Mark bucket={reviewerBucket(p.run.status)} />
        <span class="min-w-0 truncate text-foreground-subtle">{p.run.label}</span>
        <span class="ml-auto shrink-0 font-mono text-[10px] tabular-nums text-foreground-dim">
          {reviewerDuration(p.run)}
        </span>
      </button>
      <Show when={open()}>
        <div class="pb-1 pl-12 pr-2">
          <Show when={p.run.detail}>
            <p class="text-[10px] text-foreground-dim">{p.run.detail}</p>
          </Show>
          <Show
            when={log()}
            fallback={
              <p class="text-[10px] text-foreground-dim">
                {log() === null ? "Loading…" : "No output yet"}
              </p>
            }
          >
            <pre class="max-h-48 overflow-y-auto whitespace-pre-wrap break-words rounded-md bg-surface-sunken px-1.5 py-1 font-mono text-[9px] leading-snug text-foreground-subtle">
              {log()}
            </pre>
          </Show>
        </div>
      </Show>
    </li>
  );
};

const GateButton: Component<{ label: string; hint: string; onClick: () => void }> = (p) => (
  <button
    type="button"
    class="focus-ring rounded-md px-1.5 py-0.5 text-[10px] text-foreground-dim hover:bg-hover hover:text-foreground"
    title={p.hint}
    onClick={() => p.onClick()}
  >
    {p.label}
  </button>
);

/**
 * Behind the gate's status line: who reviews this pull request, and the two
 * things the user may do about it — run it again, or wave this head through.
 * Skipping asks twice; it is the one way around the gate.
 */
const GateBody: Component<{ path: string; gate: ReviewGate | undefined }> = (p) => {
  const [confirmSkip, setConfirmSkip] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const act = (run: (path: string) => Promise<void>) => {
    setConfirmSkip(false);
    setError(null);
    void run(p.path).catch((e) => setError(e instanceof Error ? e.message : String(e)));
  };
  const skippable = () => p.gate?.status !== "passed" && p.gate?.status !== "overridden";
  return (
    <>
      <ul class="flex flex-col">
        <For each={p.gate?.reviewers ?? []}>
          {(run) => <ReviewerRow path={p.path} number={p.gate?.number ?? 0} run={run} />}
        </For>
      </ul>
      <div class="flex items-center pl-[22px]">
        <Show
          when={!confirmSkip()}
          fallback={
            <>
              <GateButton
                label="Skip the gate"
                hint="Let this pull request merge without a passing review"
                onClick={() => act(skipGate)}
              />
              <GateButton
                label="Cancel"
                hint="Keep the gate"
                onClick={() => setConfirmSkip(false)}
              />
            </>
          }
        >
          <GateButton
            label={p.gate?.status === "running" ? "Restart" : "Run again"}
            hint="Review this pull request again, from scratch"
            onClick={() => act(rerunGate)}
          />
          <Show when={skippable()}>
            <GateButton
              label="Skip…"
              hint="Merge without a passing review"
              onClick={() => setConfirmSkip(true)}
            />
          </Show>
        </Show>
      </div>
      <Show when={error()}>
        <p class="py-0.5 pl-7 pr-2 text-[10px] text-destructive">{error()}</p>
      </Show>
    </>
  );
};

/* ---------- view ---------- */

/** Jump to the worktree that has this PR checked out, or open it on GitHub. */
function activatePr(pr: PullRequestSummary): void {
  if (pr.worktreePath) {
    window.dispatchEvent(
      new CustomEvent("raum:worktree-tab-requested", {
        detail: { path: pr.worktreePath, tab: "github" },
      }),
    );
    return;
  }
  openExternal(pr.url);
}

/** What the colour of the row's number means, in words, for its tooltip. */
function prStateWords(pr: PullRequestSummary): string {
  if (pr.isDraft) return "Draft";
  if (pr.reviewDecision === "CHANGES_REQUESTED") return "Changes requested";
  const s = pr.checksSummary;
  if (s.fail > 0) return `${s.fail} check${s.fail === 1 ? "" : "s"} failing`;
  if (s.pending > 0) return `${s.pass}/${s.total} checks passed, ${s.pending} running`;
  return s.total > 0 ? "All checks passed" : "No checks";
}

/** One open PR that is not this worktree's. */
const PrRow: Component<{ pr: PullRequestSummary }> = (p) => (
  <li>
    <button
      type="button"
      class="focus-ring flex h-6 w-full items-center gap-2 rounded-md pl-7 pr-2 text-left text-[11px] hover:bg-hover"
      title={[
        `#${p.pr.number} ${p.pr.title}`,
        prStateWords(p.pr),
        [p.pr.headRefName, p.pr.author].filter(Boolean).join(" · "),
        p.pr.worktreePath ? "Checked out here — opens its worktree" : "Opens on GitHub",
      ].join("\n")}
      onClick={() => activatePr(p.pr)}
    >
      <span
        class={`shrink-0 font-mono text-[10px] ${prNumberClass(p.pr) || "text-foreground-dim"}`}
      >
        #{p.pr.number}
      </span>
      <span class="min-w-0 truncate text-foreground-subtle">{p.pr.title}</span>
      <span class="ml-auto shrink-0 font-mono text-[10px] tabular-nums text-foreground-dim">
        {formatAge(p.pr.updatedAt)}
      </span>
    </button>
  </li>
);

/** This worktree's own pull request: what it is, where it stands, the merge. */
const PrDetail: Component<{
  pr: PullRequest;
  path: string;
  onMerge: () => void;
}> = (props) => {
  const groups = createMemo(() => groupChecks(props.pr.checks));
  const cells = createMemo(() => statusCells(props.pr));
  /** This PR's record, and the part of it that answers for the PR's current
   *  head — a verdict about an earlier push shows as waiting, not as passed. */
  const record = createMemo(() => gateForPath(props.path, props.pr.number));
  const gate = createMemo(() => gateForPr(props.pr, record()));
  /** Gated at all: the gate is on and this is a PR it reviews. */
  const gated = createMemo(() => gateActive() && props.pr.state === "OPEN" && !props.pr.isDraft);
  const gateCell = createMemo<Cell>(() => ({
    bucket: gateBucket(gate()),
    ...gateLabel(gate()),
    sub: "",
  }));
  const action = createMemo(() => mergeAction(props.pr, gateBlocker(props.pr, record())));
  // Detail unfolds by itself only when it holds something to act on.
  const [checksOpen, toggleChecks] = createFold(() => cells().checks.bucket === "fail");
  const [gateOpen, toggleGate] = createFold(() => gateCell().bucket === "fail");
  return (
    <section class="px-1 pb-1 pt-2">
      <div class="flex items-start gap-1 pl-2">
        <p class="line-clamp-2 min-w-0 flex-1 text-xs font-medium leading-snug text-foreground">
          <span class="font-mono text-[11px] font-normal text-foreground-dim">
            #{props.pr.number}
          </span>{" "}
          {props.pr.title}
        </p>
        <Tooltip openDelay={200}>
          <TooltipTrigger
            as="button"
            type="button"
            class="focus-ring flex size-5 shrink-0 items-center justify-center rounded-md text-[11px] text-foreground-dim hover:bg-hover hover:text-foreground"
            aria-label="Open pull request on GitHub"
            onClick={() => openExternal(props.pr.url)}
          >
            <span aria-hidden="true">↗</span>
          </TooltipTrigger>
          <TooltipPortal>
            <TooltipContent>Open on GitHub</TooltipContent>
          </TooltipPortal>
        </Tooltip>
      </div>
      <p
        class="mt-0.5 truncate px-2 text-[10px] text-foreground-dim"
        title={`${props.pr.headRefName} → ${props.pr.baseRefName}${
          props.pr.author ? ` · by ${props.pr.author}` : ""
        }`}
      >
        {props.pr.isDraft ? "Draft · " : ""}into {props.pr.baseRefName} · updated{" "}
        {formatAge(props.pr.updatedAt)} ago
      </p>

      <div class="mt-2 flex flex-col">
        <Show
          when={groups().length > 0}
          fallback={<StatusRow title="Checks" cell={cells().checks} />}
        >
          <StatusRow
            title="Checks"
            cell={cells().checks}
            open={checksOpen()}
            onToggle={toggleChecks}
          />
          <Show when={checksOpen()}>
            <ul class="flex flex-col">
              <For each={groups()}>{(group) => <CheckGroupRow group={group} />}</For>
            </ul>
          </Show>
        </Show>
        <StatusRow title="Review" cell={cells().review} />
        <StatusRow title="Merge" cell={cells().merge} />
        {/* The review gate: background reviewers, not panes. */}
        <Show when={gated()}>
          <StatusRow title="Gate" cell={gateCell()} open={gateOpen()} onToggle={toggleGate} />
          <Show when={gateOpen()}>
            <GateBody path={props.path} gate={gate()} />
          </Show>
        </Show>
      </div>

      <div class="mt-2 px-2">
        <Tooltip openDelay={200}>
          <TooltipTrigger
            as="button"
            type="button"
            class="focus-ring flex h-7 w-full items-center justify-center gap-1 rounded-lg text-[11px] font-medium transition-colors disabled:cursor-not-allowed"
            classList={{
              "bg-primary text-primary-foreground hover:bg-primary/90": !action().disabled,
              "border border-border text-foreground-dim": action().disabled,
            }}
            disabled={action().disabled}
            onClick={() => props.onMerge()}
          >
            <span class="truncate">{action().label}</span>
            <Show when={!action().disabled}>
              <span aria-hidden="true">▾</span>
            </Show>
          </TooltipTrigger>
          <TooltipPortal>
            <TooltipContent>{action().hint}</TooltipContent>
          </TooltipPortal>
        </Tooltip>
      </div>
    </section>
  );
};

export const GithubView: Component<GithubViewProps> = (props) => {
  const entry = createMemo(() => prForPath(props.worktree.path));
  const pr = createMemo(() => entry()?.pr ?? null);
  const allPrs = createMemo(() => prsForProject(props.projectSlug));
  const loading = createMemo(() => entry() === undefined && allPrs() === undefined);

  /** Every other open PR, newest first. */
  const otherPrs = createMemo<PullRequestSummary[]>(() => {
    const own = pr()?.number;
    return (allPrs() ?? [])
      .filter((p) => p.number !== own)
      .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt));
  });
  const failingPrs = createMemo(
    () => otherPrs().filter((p) => prNumberClass(p) === "text-destructive").length,
  );

  const [mergeOpen, setMergeOpen] = createSignal(false);
  const [deleteOffer, setDeleteOffer] = createSignal(false);

  // Newest deployment first.
  const deployments = createMemo<DeploymentEnv[]>(() =>
    [...deploymentsForProject(props.projectSlug)].sort(
      (a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt),
    ),
  );
  const releases = createMemo<Release[]>(() => releasesForProject(props.projectSlug));

  const releaseDetail = (r: Release): string | undefined =>
    r.isLatest
      ? "latest"
      : r.isDraft
        ? "draft"
        : r.isPrerelease
          ? "pre-release"
          : r.name && r.name !== r.tagName
            ? r.name
            : undefined;

  return (
    <div class="flex flex-col gap-1 pb-2">
      {/* Deployments lead the view as the repo's standing: one line per
          environment, always shown. Absent when the repo has none. */}
      <Show when={deployments().length > 0}>
        <ul class="flex flex-col px-1 pt-1" aria-label="Deployments">
          <For each={deployments()}>
            {(env) => (
              <li>
                <Row
                  flush
                  bucket={env.bucket}
                  name={env.environment}
                  detail={env.ref ? `from ${env.ref}` : undefined}
                  trailing={formatAge(env.updatedAt)}
                  url={env.environmentUrl ?? env.logUrl}
                  hint={`Deployment to ${env.environment} · ${env.state.toLowerCase()}${
                    env.sha ? ` · ${env.sha}` : ""
                  }${env.message ? `\n${env.message}` : ""}`}
                />
              </li>
            )}
          </For>
        </ul>
      </Show>
      <Show
        when={!loading()}
        fallback={<p class="px-3 py-2 text-[11px] text-foreground-dim">Loading…</p>}
      >
        {/* This branch's pull request. */}
        <Show
          when={pr()}
          fallback={
            <p class="px-3 pb-1 pt-2 text-[11px] text-foreground-dim">
              No pull request for this branch
            </p>
          }
        >
          {(p) => (
            <PrDetail pr={p()} path={props.worktree.path} onMerge={() => setMergeOpen(true)} />
          )}
        </Show>

        {/* Every other open PR of the repo: one line until opened. On the base
            row, which has no pull request of its own, it starts open. */}
        <Show when={otherPrs().length > 0}>
          <Section
            title={pr() ? "Other pull requests" : "Pull requests"}
            openByDefault={props.isMain && pr() === null}
            summary={
              <>
                <Show when={failingPrs() > 0}>
                  <span class="text-destructive">{failingPrs()} failing</span>
                </Show>
                <span>{otherPrs().length}</span>
              </>
            }
          >
            <ul class="flex flex-col">
              <For each={otherPrs()}>{(row) => <PrRow pr={row} />}</For>
            </ul>
          </Section>
        </Show>
      </Show>

      {/* Releases: the header names the newest. Absent when the repo has none. */}
      <Show when={releases()[0]}>
        {(latest) => (
          <Section
            title="Releases"
            openByDefault={false}
            summary={
              <span class="truncate">
                {latest().tagName} · {formatAge(latest().publishedAt)}
              </span>
            }
          >
            <ul class="flex flex-col">
              <For each={releases()}>
                {(r) => (
                  <li>
                    <Row
                      bucket={r.isLatest ? "pass" : "skipped"}
                      name={r.tagName}
                      detail={releaseDetail(r)}
                      trailing={formatAge(r.publishedAt)}
                      url={r.url}
                    />
                  </li>
                )}
              </For>
            </ul>
          </Section>
        )}
      </Show>

      {/* Merge sheet — offers the delete-worktree flow afterwards, never runs it. */}
      <Show when={mergeOpen() && pr()}>
        {(p) => (
          <Suspense>
            <MergePrSheet
              open={true}
              path={props.worktree.path}
              pr={p()}
              onClose={() => setMergeOpen(false)}
              onMerged={() => {
                setMergeOpen(false);
                if (!props.isMain) setDeleteOffer(true);
              }}
            />
          </Suspense>
        )}
      </Show>

      <Show when={deleteOffer()}>
        <Suspense>
          <DeleteWorktreeModal
            open={true}
            projectSlug={props.projectSlug}
            worktree={props.worktree}
            onClose={() => setDeleteOffer(false)}
            onDeleted={() => setDeleteOffer(false)}
          />
        </Suspense>
      </Show>
    </div>
  );
};
