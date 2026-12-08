/**
 * Worktree setup script — the script an agent writes so new worktrees of a
 * project are ready to run where hydration alone is not enough (a Python
 * virtual environment has to be recreated, for example).
 *
 * The backend (`commands/worktree_setup.rs`) runs the agent and activates the
 * script; this module is the typed IPC surface plus the one app-wide listener
 * that tells the user how a run ended.
 */

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { toast } from "solid-sonner";

import { projectBySlug } from "../stores/projectStore";

export type WorktreeSetupState =
  | "none"
  | "running"
  | "proposed"
  | "active"
  | "not-needed"
  | "failed";

export interface WorktreeSetupStatus {
  state: WorktreeSetupState;
  /** The proposed script, or else the active one. */
  script: string | null;
  /** Absolute path of the approved script (the `postCreate` value when active). */
  scriptPath: string;
  /** The harness writing the script right now. */
  harness: string | null;
  /** Why the last run failed. */
  message: string | null;
  /** A `postCreate` script the user configured themselves. */
  ownHook: string | null;
  /** Gitignored paths hydration leaves out that have to be recreated. */
  needsSetup: string[];
}

export const WORKTREE_SETUP_CHANGED = "worktree-setup-changed";

export function worktreeSetupStatus(slug: string): Promise<WorktreeSetupStatus> {
  return invoke<WorktreeSetupStatus>("worktree_setup_status", { slug });
}

export function generateWorktreeSetup(slug: string): Promise<void> {
  return invoke("worktree_setup_generate", { slug });
}

/** Resolves with the `postCreate` value that is now set. */
export function approveWorktreeSetup(slug: string): Promise<string> {
  return invoke<string>("worktree_setup_approve", { slug });
}

export function discardWorktreeSetup(slug: string): Promise<void> {
  return invoke("worktree_setup_discard", { slug });
}

/** Call `onChange` whenever the setup status of the project `slug()` changes. */
export function onWorktreeSetupChanged(
  slug: () => string,
  onChange: () => void,
): Promise<UnlistenFn> {
  return listen<{ slug: string }>(WORKTREE_SETUP_CHANGED, (ev) => {
    if (ev.payload.slug === slug()) onChange();
  });
}

/**
 * App-wide: tell the user how an agent's run ended — they did not start it,
 * and the script it wrote now runs for every new worktree. One toast per run.
 */
export function subscribeWorktreeSetupEvents(): Promise<UnlistenFn> {
  /** Projects an agent was seen writing for, so only a finished run is announced. */
  const writing = new Set<string>();
  return listen<{ slug: string }>(WORKTREE_SETUP_CHANGED, (ev) => {
    const slug = ev.payload.slug;
    void worktreeSetupStatus(slug)
      .then((status) => {
        if (status.state === "running") {
          writing.add(slug);
          return;
        }
        if (!writing.delete(slug)) return;
        const name = projectBySlug().get(slug)?.name ?? slug;
        if (status.state === "active") {
          toast(`New worktrees of ${name} now set themselves up`, {
            description:
              "An agent wrote a setup script for what hydration cannot carry over. It runs after every new worktree is created. See or change it in the project's settings.",
            duration: 12_000,
          });
        } else if (status.state === "proposed") {
          toast(`Setup script ready for ${name}`, {
            description:
              "An agent wrote a setup script. It replaces your own once you approve it in the project's settings.",
            duration: 12_000,
          });
        } else if (status.state === "failed") {
          toast.error(`Setup script for ${name} failed`, {
            description: status.message ?? "The agent did not produce a script.",
            duration: 12_000,
          });
        }
      })
      .catch(() => {
        /* Project gone, or Tauri context unavailable. */
      });
  });
}
