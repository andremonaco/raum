/**
 * §2 / §9 — one worktree in the sidebar's session tree.
 *
 * The header is one compact line of the worktree's general info — where it
 * came from and its branch (`dev → feat/x`), its pull request, a diffstat bar
 * and ahead/behind — and selects the worktree; the main worktree is pinned
 * first and shows its branch alone. Its sessions are listed directly
 * beneath it (`SessionRows`). When the worktree is open, its Changes / History
 * / Files / GitHub detail renders into the sidebar's detail section (through
 * `detailMount`) inside one scroll viewport; this component still owns
 * that detail's state and modals, so they stay entangled with the worktree.
 *
 * Reconstructed from the retired `worktree-row.tsx` + `worktree-switcher-row.tsx`:
 *   • retains the live `worktree-status-changed` stream while mounted, so even
 *     collapsed headers show fresh dirty / ahead-behind / LOC.
 *   • hosts the per-worktree diff/editor modals and (main only) the branch
 *     picker — only the open tab can trigger them.
 */

import {
  Component,
  For,
  Show,
  Suspense,
  createEffect,
  createMemo,
  createSignal,
  lazy,
  onCleanup,
  onMount,
} from "solid-js";
import { Portal } from "solid-js/web";

import {
  EMPTY_WORKTREE_STATUS,
  releaseWorktreeStatusStream,
  retainWorktreeStatusStream,
  worktreeStatusByPath,
  type Worktree,
} from "../../stores/worktreeStore";
import {
  envDotsForProject,
  prForPath,
  releasePrStream,
  retainPrStream,
} from "../../stores/githubStore";
import { gateBlocker, gateForPath, gateForPr } from "../../stores/reviewGateStore";
import { harnessCountsForWorktree } from "../../stores/terminalStore";
import { prChipLabel, prNumberClass, prSummaryLines } from "../../lib/prChip";
import { createCountUp } from "../../lib/createCountUp";
import { GitBranchIcon, GitMergeIcon, LoaderIcon, PlusIcon } from "../icons";
import { Hint } from "../ui/hint";
import { Tooltip, TooltipContent, TooltipPortal, TooltipTrigger } from "../ui/tooltip";
import { DeployMarks } from "./deploy-marks";
import { DiffBar } from "./diff-bar";
import { TrashGlyph } from "./glyphs";
import { MainBranchPicker } from "./main-branch-picker";
import { SessionRows } from "./session-rows";
import { WorktreeDetail } from "./worktree-detail";
import type { DiffTarget, ExpandedTabId, WorktreeTabProps } from "./types";

const DiffViewerModal = lazy(() =>
  import("../diff-viewer-modal").then((m) => ({ default: m.DiffViewerModal })),
);
const FileEditorModal = lazy(() =>
  import("../file-editor-modal").then((m) => ({ default: m.FileEditorModal })),
);

/**
 * Resolve the "sprouted from" base label for additional worktrees. Prefers the
 * explicit baseBranch, then the tracking upstream (stripped of `origin/`), then
 * the project's main branch. Returns null when it equals the worktree's own
 * branch (no useful arrow to draw).
 */
function resolveBaseBranchLabel(wt: Worktree, fallback: string | null): string | null {
  let base: string | null = null;
  if (wt.baseBranch && wt.baseBranch.length > 0) base = wt.baseBranch;
  else if (wt.upstream && wt.upstream.length > 0) base = wt.upstream.replace(/^origin\//, "");
  else if (fallback && fallback.length > 0) base = fallback;
  if (base === null) return null;
  if (wt.branch !== null && base === wt.branch) return null;
  return base;
}

/** `{branch-slug}` as raum's path patterns spell it (the `slug` crate):
 *  lowercase ASCII letters and digits, every other run a single `-`. */
export function branchSlug(name: string): string {
  return name
    .normalize("NFKD")
    .replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

/** Whether a worktree folder is just its branch spelled as a path: raum's
 *  `{branch-slug}` (`fix/x-y` → `fix-x-y`), or the last segment a
 *  `{branch-name}` pattern leaves (`fix/x-y` → `x-y`). */
export function worktreeNameIsBranch(folder: string, branch: string): boolean {
  const name = branchSlug(folder);
  return name === branchSlug(branch) || name === branchSlug(branch.split("/").pop() ?? branch);
}

/** A branch name that may wrap after each `/` as well as at its hyphens,
 *  so a long name folds at its own seams instead of mid-word. */
const BranchName: Component<{ name: string }> = (props) => (
  <For each={props.name.split("/")}>
    {(part, i) => (
      <>
        <Show when={i() > 0}>
          /<wbr />
        </Show>
        {part}
      </>
    )}
  </For>
);

export const WorktreeTab: Component<WorktreeTabProps> = (props) => {
  const [diffTarget, setDiffTarget] = createSignal<DiffTarget | null>(null);
  const [editorPath, setEditorPath] = createSignal<string | null>(null);
  // Abs path of the file most recently opened in the editor (Files active-file
  // highlight); local to this tab so each worktree tracks its own.
  const [activeEditorPath, setActiveEditorPath] = createSignal<string | null>(null);
  const [branchesOpen, setBranchesOpen] = createSignal(false);
  createEffect(() => {
    if (!props.isActive) setBranchesOpen(false);
  });

  // Which detail tab the next open should land on (the PR chip deep-links to
  // `github`), plus a handle on the mounted detail's tab selector so a chip
  // click on an already-open tab switches instead of doing nothing.
  const [initialTab, setInitialTab] = createSignal<ExpandedTabId>("changes");
  let selectDetailTab: ((id: ExpandedTabId) => void) | undefined;

  const prEntry = createMemo(() => prForPath(props.worktree.path));
  const pullRequest = createMemo(() => {
    const entry = prEntry();
    return entry?.available === true ? entry.pr : null;
  });

  // The review gate runs in the background, so the collapsed row is where it
  // has to be noticed: a dim word next to the PR number while it blocks.
  const gateChip = createMemo(() => {
    const pr = pullRequest();
    if (!pr) return "";
    const record = gateForPath(props.worktree.path, pr.number);
    if (gateBlocker(pr, record) === null) return "";
    // The part of the record that answers for the PR's current head: a
    // verdict about an earlier push is not this head's failure.
    const gate = gateForPr(pr, record);
    return !gate || gate.status === "running" ? "reviewing" : "gate \u2717";
  });

  /** Sessions of this worktree blocked on the user. The same count the
   *  project's tab carries in the top bar, one level down, so the way from
   *  the project to the waiting pane is marked at every step. */
  const waiting = createMemo(() => harnessCountsForWorktree(props.worktree.path).waiting);

  /** Deployments made from this worktree's branch. */
  const branchEnvs = createMemo(() => {
    const branch = props.worktree.branch;
    return branch ? envDotsForProject(props.projectSlug).filter((env) => env.ref === branch) : [];
  });

  /** The gate's objection in words, for the PR chip's tooltip. */
  const gateText = createMemo(() => {
    const pr = pullRequest();
    return pr ? gateBlocker(pr, gateForPath(props.worktree.path, pr.number)) : null;
  });

  const status = createMemo(
    () => worktreeStatusByPath()[props.worktree.path] ?? EMPTY_WORKTREE_STATUS,
  );
  const statusPending = createMemo(() => worktreeStatusByPath()[props.worktree.path] === undefined);

  /** Ahead/behind counts spelled out against the branch they are measured from. */
  const syncHint = createMemo(() => {
    const s = status();
    const against = s.upstream ?? "its upstream";
    const n = (count: number) => `${count} commit${count === 1 ? "" : "s"}`;
    const parts: string[] = [];
    if (s.ahead > 0) parts.push(`${n(s.ahead)} ahead of ${against}`);
    if (s.behind > 0) parts.push(`${n(s.behind)} behind ${against}`);
    return parts.join(" \u00b7 ");
  });

  // Tween the live diffstat so its +N / -M count up/down as files change in
  // this worktree, instead of snapping. The stream is already live (the retain
  // below), so these animate on every backend status push. Memo per field so an
  // unrelated status change (ahead/behind/dirty/stash) doesn't restart an
  // in-flight count — createMemo's `===` drops same-value notifications.
  const insertions = createMemo(() => status().insertions);
  const deletions = createMemo(() => status().deletions);
  const displayIns = createCountUp(insertions);
  const displayDel = createCountUp(deletions);

  // Live status while this tab is mounted (collapsed headers stay fresh).
  // `createEffect` + `onCleanup` covers unmount AND path changes in one place;
  // the backend reconciles the declarative set, so a remount never leaks a watch.
  createEffect(() => {
    const path = props.worktree.path;
    setDiffTarget(null);
    setEditorPath(null);
    retainWorktreeStatusStream(path);
    retainPrStream(path);
    onCleanup(() => {
      releaseWorktreeStatusStream(path);
      releasePrStream(path);
    });
  });

  // A worktree's name is its folder. raum names it after the branch, so the
  // row usually names the branch alone; a worktree made elsewhere (plain git,
  // another tool) or switched to another branch since is headed by its own
  // name, with the branch beneath. The main worktree's folder is the project.
  const folderName = createMemo(() => {
    const parts = props.worktree.path.split("/");
    return parts[parts.length - 1] ?? props.worktree.path;
  });
  const ownName = createMemo(() => {
    const branch = props.worktree.branch;
    if (props.isMain || branch === null) return null;
    return worktreeNameIsBranch(folderName(), branch) ? null : folderName();
  });
  const rowTitle = createMemo(() =>
    props.isMain
      ? `${folderName()} \u2014 the project's main repo. ${
          props.isActive ? "Click to switch branch" : "Click to show its terminals"
        }`
      : props.worktree.path,
  );

  const baseLabel = createMemo(() =>
    props.isMain ? null : resolveBaseBranchLabel(props.worktree, props.mainBranchFallback),
  );

  /** Ask for a detail view by dispatching the same window event Spotlight and
   *  the attention rail use, so in-sidebar clicks and outside deep links share
   *  one path (the listener below is the only place that acts on it). */
  const requestDetailTab = (id: ExpandedTabId) => {
    window.dispatchEvent(
      new CustomEvent("raum:worktree-tab-requested", {
        detail: { path: props.worktree.path, tab: id },
      }),
    );
  };

  /** Deep link into one detail view: open the accordion (if collapsed) on that
   *  tab, or switch the already-mounted detail to it. */
  const openDetailTab = (id: ExpandedTabId) => {
    setInitialTab(id);
    if (props.isOpen) selectDetailTab?.(id);
    else props.onToggle();
  };

  // Same deep link from outside the sidebar: Spotlight PR activation and the
  // attention rail select the worktree, then ask its tab to show a view (see
  // `focusWorktree` in `lib/githubAttention.ts`). Only the tab whose path
  // matches reacts.
  onMount(() => {
    const onTabRequested = (ev: Event) => {
      const detail = (ev as CustomEvent<{ path?: string; tab?: ExpandedTabId }>).detail;
      if (!detail || detail.path !== props.worktree.path || !detail.tab) return;
      openDetailTab(detail.tab);
    };
    window.addEventListener("raum:worktree-tab-requested", onTabRequested);
    onCleanup(() => window.removeEventListener("raum:worktree-tab-requested", onTabRequested));
  });

  const openEditor = (absPath: string) => {
    setEditorPath(absPath);
    setActiveEditorPath(absPath);
  };

  const diffSource = (target: DiffTarget) =>
    target.mode === "commit"
      ? ({ kind: "commit", hash: target.hash, shortHash: target.shortHash } as const)
      : ({ kind: "worktree", staged: target.staged } as const);

  /** The main row selects its terminal scope before it can toggle the branch picker. */
  const onHeaderClick = () => {
    if (!props.isMain || !props.isActive) {
      props.onToggle();
      return;
    }
    if (!props.isOpen) props.onToggle();
    setBranchesOpen(!branchesOpen());
  };

  let headerButton: HTMLButtonElement | undefined;
  /** A press anywhere on the header acts as the branch button (whose own
   *  click, mouse or keyboard, bubbles here); the header's other buttons
   *  (PR chip, actions, "+") do their own thing. */
  const onHeaderAreaClick = (ev: MouseEvent) => {
    const control = (ev.target as Element | null)?.closest("button");
    if (control && control !== headerButton) return;
    onHeaderClick();
  };

  /** The line under the branch: where it came from, then its status. Main
   *  has no base, so it gets the line only while there is status to show. */
  const hasSubline = createMemo(
    () =>
      !props.isMain ||
      baseLabel() !== null ||
      statusPending() ||
      branchEnvs().length > 0 ||
      waiting() > 0 ||
      pullRequest() !== null ||
      displayIns() > 0 ||
      displayDel() > 0 ||
      status().ahead > 0 ||
      status().behind > 0,
  );

  const detail = () => (
    <div
      class="no-scrollbar min-h-0 flex-1 overflow-x-hidden overflow-y-auto"
      role="group"
      aria-label="Worktree detail content"
      tabIndex={0}
    >
      <WorktreeDetail
        worktree={props.worktree}
        projectSlug={props.projectSlug}
        status={status()}
        statusPending={statusPending()}
        onOpenDiff={setDiffTarget}
        onOpenEditor={openEditor}
        activeEditorPath={activeEditorPath()}
        isMain={props.isMain}
        initialTab={initialTab()}
        onReady={(select) => (selectDetailTab = select)}
      />
    </div>
  );

  return (
    <li
      // Each worktree and its sessions form one group, set apart from the next.
      class="group/wt diff-bar-host relative flex select-none flex-col [&:not(:first-child)]:mt-2"
      classList={{
        "min-h-0 flex-1": props.isOpen && !props.detailMount,
        "shrink-0": !props.isOpen || !!props.detailMount,
      }}
    >
      {/* ---- Header — the branch on a line of its own, never cut short;
          beneath it, smaller, the branch it sprouted from and the worktree's
          status. A press anywhere on it selects the worktree and opens its
          detail; the PR chip and the actions are buttons of their own. ---- */}
      <div
        // A heading, not a selection: the open worktree is told apart by weight
        // and brightness alone, so the one filled row in the tree is always the
        // focused session.
        class="flex shrink-0 flex-col rounded-lg py-[3px] pr-1.5 transition-colors duration-150 hover:bg-hover"
        // The branch list folds on a click elsewhere; this row is not elsewhere.
        data-branch-picker={props.isMain ? "" : undefined}
        onClick={onHeaderAreaClick}
      >
        <div class="flex min-w-0 items-start gap-1.5">
          <button
            ref={(el) => (headerButton = el)}
            type="button"
            class="focus-ring flex min-w-0 flex-1 items-start gap-1.5 rounded-md pl-2 text-left font-mono text-[11px] leading-5"
            classList={{
              "font-semibold text-foreground": props.isActive || props.isOpen,
              "font-medium text-foreground-subtle": !props.isActive && !props.isOpen,
            }}
            title={rowTitle()}
            aria-current={props.isActive ? "true" : undefined}
            aria-expanded={props.isMain ? branchesOpen() : props.isOpen}
          >
            {/* Marks the row as a worktree: sessions beneath carry their
                harness's mark in the indented column, this one sits at the edge. */}
            <GitBranchIcon
              class="mt-[3px] size-3.5 shrink-0"
              classList={{ "text-foreground-dim": !props.isActive && !props.isOpen }}
            />
            {/* Wraps rather than truncates: the name is how a worktree is known. */}
            <span class="min-w-0 [overflow-wrap:anywhere]">
              <BranchName name={ownName() ?? props.worktree.branch ?? folderName()} />
            </span>
          </button>

          {/* Main row: start a new worktree. Always there, quietly — it is the
              only way in, so it must not hide behind a hover. */}
          <Show when={props.onRequestCreate}>
            <Tooltip>
              <TooltipTrigger
                as="button"
                type="button"
                class="focus-ring flex size-5 shrink-0 items-center justify-center rounded-md text-foreground-dim transition-colors duration-100 hover:bg-hover hover:text-foreground"
                aria-label="New worktree"
                onClick={() => props.onRequestCreate?.()}
              >
                <PlusIcon class="size-3" />
              </TooltipTrigger>
              <TooltipPortal>
                <TooltipContent>New worktree</TooltipContent>
              </TooltipPortal>
            </Tooltip>
          </Show>
        </div>

        <Show when={hasSubline()}>
          {/* Indented to the name above (button inset + mark + gap). The
              branch, when the worktree has a name of its own, and its base
              wrap rather than truncate, like the name. */}
          <div class="flex min-h-[18px] min-w-0 items-start gap-1.5 pl-[28px]">
            <Show when={ownName() !== null || baseLabel() !== null}>
              <span class="min-w-0 font-mono text-[10px] leading-[18px] [overflow-wrap:anywhere]">
                <Show when={ownName() !== null && props.worktree.branch}>
                  {(branch) => (
                    <span class="text-foreground-subtle" title={`On branch ${branch()}`}>
                      <BranchName name={branch()} />{" "}
                    </span>
                  )}
                </Show>
                <Show when={baseLabel()}>
                  {(base) => (
                    <span class="text-foreground-dim" title={`Sprouted from ${base()}`}>
                      from <BranchName name={base()} />
                    </span>
                  )}
                </Show>
              </span>
            </Show>
            <span class="ml-auto flex h-[18px] shrink-0 items-center gap-1.5">
              <Show when={statusPending()}>
                <LoaderIcon class="size-3 shrink-0 animate-spin text-foreground-dim" />
              </Show>
              {/* Pipelines of this branch only: one mark per environment deployed
                  from it. The project's full set is on its tab in the top bar. */}
              <Show when={branchEnvs().length > 0}>
                <DeployMarks envs={branchEnvs()} />
              </Show>

              {/* Sessions waiting for the user: the top bar's badge, first among
            the row's status so it reads before the PR and the diffstat. */}
              <Show when={waiting() > 0}>
                <Hint
                  label={`${waiting()} session${waiting() === 1 ? " is" : "s are"} waiting for your input`}
                  class="shrink-0 rounded-[4px] bg-warning/15 px-1 font-mono text-[10px] leading-4 tabular-nums text-warning"
                >
                  {waiting()}
                </Hint>
              </Show>

              {/* Pull request: number, what blocks it (nothing when green), and the
            review gate while it objects. Opens the GitHub view. */}
              <Show when={pullRequest()}>
                {(pr) => (
                  <Tooltip>
                    <TooltipTrigger
                      as="button"
                      type="button"
                      class="focus-ring flex h-[18px] shrink-0 items-center gap-1 rounded-[5px] border border-border px-1.5 font-mono text-[10px] text-foreground-subtle transition-colors duration-150 hover:bg-hover hover:text-foreground"
                      aria-label={`Pull request #${pr().number}: open its GitHub view`}
                      onClick={() => requestDetailTab("github")}
                    >
                      <span class={prNumberClass(pr())}>#{pr().number}</span>
                      <Show when={prChipLabel(pr())}>
                        {(label) => <span class="text-foreground-dim">{label()}</span>}
                      </Show>
                      <Show when={gateChip()}>
                        {(label) => <span class="text-foreground-dim">{label()}</span>}
                      </Show>
                    </TooltipTrigger>
                    <TooltipPortal>
                      <TooltipContent class="flex flex-col gap-0.5 text-left">
                        <For each={prSummaryLines(pr(), gateText())}>
                          {(line, i) => (
                            <span
                              classList={{
                                "font-medium": i() === 0,
                                "text-muted-foreground": i() > 0,
                              }}
                            >
                              {line}
                            </span>
                          )}
                        </For>
                      </TooltipContent>
                    </TooltipPortal>
                  </Tooltip>
                )}
              </Show>

              {/* Net churn as a bar; the figures take its place while the row is
            hovered. Fed the *displayed* (animating) values so a count-down to
            zero stays visible until the tween lands. */}
              <DiffBar
                insertions={displayIns()}
                deletions={displayDel()}
                label="Uncommitted changes"
              />

              <Show when={status().ahead > 0 || status().behind > 0}>
                <Hint
                  label={syncHint()}
                  class="flex shrink-0 items-center gap-0.5 font-mono text-[10px] text-foreground-subtle"
                >
                  <Show when={status().ahead > 0}>
                    <span>↑{status().ahead}</span>
                  </Show>
                  <Show when={status().behind > 0}>
                    <span>↓{status().behind}</span>
                  </Show>
                </Hint>
              </Show>

              {/* Row-level actions (merge + delete) — additional worktrees only; they
            take their place at the end of the status line while the row is
            hovered or holds focus, so the branch name above never moves. */}
              <Show when={!props.isMain}>
                <div class="flex w-0 shrink-0 items-center gap-0.5 overflow-hidden opacity-0 transition-opacity duration-100 focus-within:w-auto focus-within:opacity-100 group-hover/wt:w-auto group-hover/wt:opacity-100">
                  <Show when={props.onRequestMerge}>
                    <Tooltip>
                      <TooltipTrigger
                        as="button"
                        type="button"
                        class="flex size-5 items-center justify-center rounded text-foreground-dim transition-all duration-100 hover:bg-hover hover:text-success active:scale-90"
                        aria-label="Merge worktree into its base branch"
                        onClick={() => props.onRequestMerge?.()}
                      >
                        <GitMergeIcon class="size-3" />
                      </TooltipTrigger>
                      <TooltipPortal>
                        <TooltipContent>Merge into base branch</TooltipContent>
                      </TooltipPortal>
                    </Tooltip>
                  </Show>
                  <Show when={props.onRequestDelete}>
                    <Tooltip>
                      <TooltipTrigger
                        as="button"
                        type="button"
                        class="flex size-5 items-center justify-center rounded text-foreground-dim transition-all duration-100 hover:bg-hover hover:text-destructive active:scale-90"
                        aria-label="Delete worktree"
                        onClick={() => props.onRequestDelete?.()}
                      >
                        <TrashGlyph class="size-3" />
                      </TooltipTrigger>
                      <TooltipPortal>
                        <TooltipContent>Delete worktree</TooltipContent>
                      </TooltipPortal>
                    </Tooltip>
                  </Show>
                </div>
              </Show>
            </span>
          </div>
        </Show>
      </div>

      {/* Main worktree: its local branches, unfolded from the branch name. */}
      <Show when={props.isMain && branchesOpen()}>
        <MainBranchPicker projectSlug={props.projectSlug} onClose={() => setBranchesOpen(false)} />
      </Show>

      {/* ---- Sessions of this worktree, nested under its row ---- */}
      <SessionRows projectSlug={props.projectSlug} worktreePath={props.worktree.path} />

      {/* ---- Detail — Changes / History / Files / GitHub in ONE focused scroll.
          Rendered into the sidebar's detail section when the owner provides a
          mount; inline beneath the header otherwise. ---- */}
      <Show when={props.isOpen}>
        <Show
          when={props.detailMount}
          fallback={<div class="mt-0.5 flex min-h-0 flex-1 flex-col">{detail()}</div>}
        >
          {(mount) => (
            <Portal
              mount={mount()}
              ref={(el: HTMLDivElement) => (el.className = "flex min-h-0 flex-1 flex-col")}
            >
              {detail()}
            </Portal>
          )}
        </Show>
      </Show>

      {/* Diff viewer — opened from Changes / History / Files rows. */}
      <Show when={diffTarget()}>
        {(target) => (
          <Suspense>
            <DiffViewerModal
              open={true}
              worktreePath={props.worktree.path}
              file={target().file}
              source={diffSource(target())}
              onClose={() => setDiffTarget(null)}
            />
          </Suspense>
        )}
      </Show>

      {/* File editor — opened from the Changes context menu or the Files tree. */}
      <Show when={editorPath() !== null}>
        <Suspense>
          <FileEditorModal open={true} path={editorPath()} onClose={() => setEditorPath(null)} />
        </Suspense>
      </Show>
    </li>
  );
};
