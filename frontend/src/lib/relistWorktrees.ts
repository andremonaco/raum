import { invoke } from "@tauri-apps/api/core";

import { cacheWorktreeList, clearWorktreeListCache, type Worktree } from "../stores/worktreeStore";

/**
 * Re-list a project's worktrees after a create, delete or merge: the fresh
 * list replaces the cached one in place. Clearing the cache first would show
 * "No worktrees yet" for as long as the re-list took. When the re-list fails
 * the stale list is dropped instead, so the sidebar lists the project again
 * itself rather than keep showing a worktree that is gone, or hide one that
 * was just created.
 */
export async function relistWorktrees(projectSlug: string): Promise<void> {
  try {
    const items = await invoke<Worktree[]>("worktree_list", { projectSlug });
    cacheWorktreeList(projectSlug, items);
  } catch {
    clearWorktreeListCache(projectSlug);
  }
}
