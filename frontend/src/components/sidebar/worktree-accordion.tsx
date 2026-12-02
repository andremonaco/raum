/**
 * §2 / §9 — WorktreeAccordion: the expanded sidebar body, in two sections.
 *
 * The first is the session tree: every worktree of the project (the main one
 * pinned first as the local *base* repo) with its sessions nested beneath it,
 * and a "+" on the main row that starts a new worktree. The second is the detail of the one
 * open worktree — Changes / History / Files / GitHub — and fills the
 * remaining height. Neither has a surface or a header of its own: both sit on
 * the app canvas, parted only by a gap (`SIDEBAR_SECTION_CLASS`).
 *
 * Exactly one worktree is open at a time. Its `WorktreeTab` owns the detail's
 * state and modals and renders the detail into the second section through a
 * portal, so the changes handle stays per-worktree.
 *
 * Absorbs the retired `project-section.tsx` duties: lazy worktree-list fetch +
 * status seeding, main-vs-additional partition, and the Delete / Merge /
 * Create modal lifecycle (with the exact cache-invalidation preserved). Owns
 * the `openPath` coordinator.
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
  untrack,
} from "solid-js";

import {
  ALL_WORKTREES_SCOPE,
  activeWorktreeStore,
  clearWorktreeListCache,
  pruneWorktreeStatus,
  refreshWorktreeList,
  refreshWorktreeStatuses,
  worktreesByProject,
  type Worktree,
  type WorktreeScope,
} from "../../stores/worktreeStore";
import type { ProjectListItem } from "../../stores/projectStore";
import { activateView } from "../../lib/viewActivation";
import { PlusIcon } from "../icons";
import { CreateWorktreeModal } from "../create-worktree-modal";
import { AllTerminalsRow } from "./all-terminals-row";
import { SIDEBAR_SECTION_CLASS } from "./constants";
import { WorktreeTab } from "./worktree-tab";
import type { WorktreeAccordionProps } from "./types";

const DeleteWorktreeModal = lazy(() =>
  import("../delete-worktree-modal").then((m) => ({ default: m.DeleteWorktreeModal })),
);
const MergeWorktreeModal = lazy(() =>
  import("../merge-worktree-modal").then((m) => ({ default: m.MergeWorktreeModal })),
);

/**
 * Inner accordion bound to a *definite* project — mirrors the retired
 * ProjectSection so the partition memos stay null-free. Owns the per-project
 * modals and the single-open `openPath` coordinator.
 */
const ProjectAccordion: Component<{
  project: ProjectListItem;
  createOpen: boolean;
  onRequestCreate: () => void;
  onCreateClose: () => void;
}> = (listProps) => {
  const slug = createMemo(() => listProps.project.slug);

  // Lazy-load the worktree list the first time this project is shown.
  createEffect(() => {
    const s = slug();
    if (worktreesByProject()[s]) return;
    void refreshWorktreeList(s);
  });

  // Worktree whose delete modal is open — `null` = closed. (Unlinking the
  // project itself lives in the project's settings, reached from its tab.)
  const [deleteTarget, setDeleteTarget] = createSignal<Worktree | null>(null);
  const closeDeleteTarget = () => setDeleteTarget(null);

  // Merge target — `null` = closed.
  const [mergeTarget, setMergeTarget] = createSignal<Worktree | null>(null);
  const closeMergeTarget = () => setMergeTarget(null);

  const items = createMemo(() => worktreesByProject()[slug()] ?? []);

  // Seed any missing statuses once so the collapsed headers can show
  // dirty/ahead immediately. (Live updates flow through each tab's own stream.)
  createEffect(() => {
    const paths = items().map((wt) => wt.path);
    if (paths.length > 0) void untrack(() => refreshWorktreeStatuses(paths, { onlyMissing: true }));
  });

  const scope = createMemo<WorktreeScope>(
    () => activeWorktreeStore.byProject[slug()] ?? ALL_WORKTREES_SCOPE,
  );
  const activePath = createMemo(() => {
    const s = scope();
    return s.mode === "worktree" ? s.path : undefined;
  });
  const isAllActive = createMemo(() => scope().mode === "all");

  // Main worktree = the one whose path equals the project root; pinned first.
  const mainWorktree = createMemo(
    () => items().find((wt) => wt.path === listProps.project.rootPath) ?? null,
  );
  const additionalWorktrees = createMemo(() =>
    items().filter((wt) => wt.path !== listProps.project.rootPath),
  );

  // Single-open accordion: which worktree path has its detail expanded. Seeded
  // once to the active worktree (or the main repo) so the panel never starts
  // empty; thereafter driven purely by header clicks.
  const [openPath, setOpenPath] = createSignal<string | null>(null);
  let seeded = false;
  createEffect(() => {
    if (seeded) return;
    const all = items();
    if (all.length === 0) return;
    seeded = true;
    setOpenPath(untrack(() => activePath() ?? mainWorktree()?.path ?? all[0]?.path ?? null));
  });

  const toggle = (path: string) => {
    if (openPath() === path) {
      setOpenPath(null); // collapse; the active scope is left untouched
    } else {
      setOpenPath(path);
      // Scope + focus land in one batch, and the helper restores the pane the
      // user last had focused in THIS worktree (falling back to a live one).
      activateView({
        projectSlug: slug(),
        scope: { mode: "worktree", path },
        source: "mouse",
      });
    }
  };

  // Body of the detail section. The open `WorktreeTab` portals its detail here.
  const [detailMount, setDetailMount] = createSignal<HTMLElement>();
  const detailShown = createMemo(() => {
    const open = openPath();
    return open !== null && items().some((wt) => wt.path === open);
  });

  return (
    <>
      <section class={`${SIDEBAR_SECTION_CLASS} max-h-[55%] shrink-0`} aria-label="Worktrees">
        <ul class="no-scrollbar flex min-h-0 flex-col gap-px overflow-y-auto px-1">
          <Show
            when={items().length > 0}
            fallback={<li class="px-2 py-1 text-[11px] text-foreground-dim">No worktrees yet.</li>}
          >
            {/* "All worktrees" scope — only worth a row once there is more
                than one worktree to tell apart. */}
            <Show when={items().length > 1}>
              <AllTerminalsRow
                projectSlug={slug()}
                projectName={listProps.project.name}
                isActive={isAllActive()}
              />
            </Show>

            {/* Main worktree — pinned first, tagged as the local base repo. */}
            <Show when={mainWorktree()}>
              {(main) => (
                <WorktreeTab
                  worktree={main()}
                  projectSlug={slug()}
                  isActive={activePath() === main().path}
                  isOpen={openPath() === main().path}
                  isMain={true}
                  projectColor={listProps.project.color}
                  projectSigil={listProps.project.sigil}
                  mainBranchFallback={main().branch}
                  detailMount={detailMount()}
                  onToggle={() => toggle(main().path)}
                  onRequestCreate={() => listProps.onRequestCreate()}
                />
              )}
            </Show>

            {/* Added worktrees. */}
            <For each={additionalWorktrees()}>
              {(wt) => (
                <WorktreeTab
                  worktree={wt}
                  projectSlug={slug()}
                  isActive={activePath() === wt.path}
                  isOpen={openPath() === wt.path}
                  isMain={false}
                  projectColor={listProps.project.color}
                  projectSigil={listProps.project.sigil}
                  mainBranchFallback={mainWorktree()?.branch ?? null}
                  detailMount={detailMount()}
                  onToggle={() => toggle(wt.path)}
                  onRequestDelete={() => setDeleteTarget(wt)}
                  onRequestMerge={() => setMergeTarget(wt)}
                />
              )}
            </For>
          </Show>
          {/* New worktrees are started from the main row's "+". Only a project
              whose main worktree is missing needs a row of its own for it. */}
          <Show when={!mainWorktree()}>
            <li class="mt-2">
              <button
                type="button"
                class="focus-ring flex h-7 w-full items-center gap-1.5 rounded-lg px-2 text-left text-[11px] text-foreground-dim transition-colors duration-150 hover:bg-hover hover:text-foreground"
                onClick={() => listProps.onRequestCreate()}
              >
                <PlusIcon class="size-3 shrink-0" />
                <span class="truncate">New worktree</span>
              </button>
            </li>
          </Show>
        </ul>
      </section>

      <section class={`${SIDEBAR_SECTION_CLASS} flex-1`} aria-label="Worktree detail">
        <Show when={!detailShown()}>
          <p class="px-3 py-2 text-[11px] text-foreground-dim">
            Select a worktree to see its changes, history and files.
          </p>
        </Show>
        <div
          ref={setDetailMount}
          class="min-h-0 flex-1 flex-col"
          classList={{ flex: detailShown(), hidden: !detailShown() }}
        />
      </section>

      <CreateWorktreeModal
        projectSlug={slug()}
        open={listProps.createOpen}
        onClose={listProps.onCreateClose}
        onCreated={() => {
          listProps.onCreateClose();
          void refreshWorktreeList(slug());
        }}
      />

      <Show when={deleteTarget()}>
        {(wt) => {
          // Captured: `onDeleted` runs after the modal has closed the target.
          const target = wt();
          return (
            <Suspense>
              <DeleteWorktreeModal
                open={true}
                projectSlug={slug()}
                worktree={target}
                onClose={closeDeleteTarget}
                onDeleted={() => {
                  pruneWorktreeStatus(target.path);
                  clearWorktreeListCache(slug());
                  void refreshWorktreeList(slug());
                }}
              />
            </Suspense>
          );
        }}
      </Show>

      <Show when={mergeTarget()}>
        {(wt) => (
          <Suspense>
            <MergeWorktreeModal
              open={true}
              projectSlug={slug()}
              worktree={wt()}
              onClose={closeMergeTarget}
              onMerged={() => {
                clearWorktreeListCache(slug());
                void refreshWorktreeList(slug());
              }}
            />
          </Suspense>
        )}
      </Show>
    </>
  );
};

export const WorktreeAccordion: Component<WorktreeAccordionProps> = (props) => (
  // The two sections sit directly on the app canvas, inset by the grid's own
  // gutter: one pane gap from the window edge and from each other. The grid
  // supplies the gap on the right.
  <div class="flex min-h-0 flex-1 flex-col gap-[var(--pane-gap)] py-[var(--pane-gap)] pl-[var(--pane-gap)]">
    <Show
      when={props.project}
      keyed
      fallback={
        <p class="px-3 py-1 text-[11px] text-foreground-dim">No projects registered yet.</p>
      }
    >
      {(project) => (
        <ProjectAccordion
          project={project}
          createOpen={props.createOpen}
          onRequestCreate={props.onRequestCreate}
          onCreateClose={props.onCreateClose}
        />
      )}
    </Show>
  </div>
);
