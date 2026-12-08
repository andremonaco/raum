/**
 * §6 — read-only commit history as a flat list. Pages `git_log` in chunks of
 * 50 via an explicit "Load older commits" button (scroll-bottom detection
 * inside the single worktree-tab viewport buys nothing at this scale).
 *
 * One line per commit: the subject (its conventional-commit type in that
 * type's accent colour, a merge commit dimmed whole) and the relative time. Commits are split by
 * frontend-derived day headers (Today / Yesterday / "Mon D"), pinned below the
 * view-tab bar. Clicking a commit opens it in place: the subject un-truncates,
 * and below it come author and hash (copyable), the absolute date, a diffstat
 * and the changed files — clicking a file opens the diff viewer in commit
 * mode.
 *
 * Re-activating the tab refetches the newest page and resets the list only
 * when the head commit actually moved — cheap staleness fix after commits
 * land, without losing pagination on every tab switch. While the tab is
 * visible, every change of the worktree's live status runs the same
 * head-check, so a commit made in a pane appears in place. The owning
 * `WorktreeTab` retains the status stream for this path; the check is
 * coalesced (one in flight, one trailing re-run) so an agent's burst of file
 * writes costs a `git log` or two, not one per push.
 *
 * No inner scroll container: rows flow flat into the worktree tab's single
 * Scrollable; sticky date headers rely on `position: sticky` against that one
 * viewport.
 */

import {
  Component,
  For,
  Show,
  createEffect,
  createMemo,
  createResource,
  createSignal,
  on,
  onCleanup,
} from "solid-js";

import { createCoalescedTask } from "../../lib/coalescedTask";
import { formatRelativeShort } from "../../lib/relativeTime";
import { CopyIcon, LoaderIcon } from "../icons";
import { CommitDetailCard } from "./commit-detail-card";
import { gitCommitFiles, gitLog, type CommitInfo } from "./git-commands";
import type { HistoryViewProps } from "./types";

const PAGE_SIZE = 50;
const DAY_MS = 86_400_000;
/** Settle time for a burst of status pushes before the head is re-checked. */
const HEAD_CHECK_DEBOUNCE_MS = 250;

/** Start-of-day epoch (local) for calendar-day bucketing. */
function startOfDay(d: Date): number {
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

/** Frontend-derived date-group label: "Today" / "Yesterday" / "Mon D" (with a
 *  year suffix once the commit falls outside the current calendar year). */
function commitDateGroup(unixSeconds: number, now: Date): string {
  const d = new Date(unixSeconds * 1000);
  const today = startOfDay(now);
  const that = startOfDay(d);
  if (that === today) return "Today";
  if (that === today - DAY_MS) return "Yesterday";
  return d.toLocaleDateString(
    undefined,
    d.getFullYear() === now.getFullYear()
      ? { month: "short", day: "numeric" }
      : { month: "short", day: "numeric", year: "numeric" },
  );
}

/** Heuristic merge detection (CommitInfo carries no parent count) — merges are
 *  dimmed so the commits that carry work stand out. */
function isMergeCommit(c: CommitInfo): boolean {
  return /^Merge\b/.test(c.subject ?? "");
}

// Conventional-commit prefix (`type(scope)!:`) split out so the type can carry
// its accent. Returns null for non-conventional subjects (e.g. merges).
const CONVENTIONAL_RE = /^([a-z]+)(\([^)]*\))?(!)?:\s/i;
function splitConventional(subject: string): { type: string; prefix: string; rest: string } | null {
  const m = CONVENTIONAL_RE.exec(subject);
  if (!m) return null;
  return {
    type: m[1].toLowerCase(),
    prefix: `${m[1]}${m[2] ?? ""}${m[3] ?? ""}:`,
    rest: subject.slice(m[0].length),
  };
}

/**
 * Per-conventional-commit-type accent. Each type carries its own hue so the log
 * scans by category at a glance — but never green or red, which read as a
 * pass/fail status rather than a *kind* of change. Housekeeping / tooling stays
 * dim: it isn't user-facing, so it recedes.
 */
function typeAccentClass(type: string): string {
  switch (type) {
    case "feat":
      return "text-sky-400";
    case "fix":
    case "revert":
      return "text-violet-400";
    case "perf":
      return "text-amber-400";
    case "refactor":
      return "text-fuchsia-400";
    case "docs":
      return "text-cyan-400";
    default:
      return "text-foreground-dim";
  }
}

export const HistoryView: Component<HistoryViewProps> = (props) => {
  const [commits, setCommits] = createSignal<CommitInfo[]>([]);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [exhausted, setExhausted] = createSignal(false);
  const [expandedHash, setExpandedHash] = createSignal<string | null>(null);
  // Which full hash was just copied (drives the brief copy affordance feedback).
  const [copiedHash, setCopiedHash] = createSignal<string | null>(null);
  let initialized = false;
  /** Bumped whenever the list is replaced from the top, so an older page
   *  fetched against the previous list is dropped instead of appended. */
  let listGeneration = 0;

  const [commitFiles] = createResource(expandedHash, (hash) =>
    gitCommitFiles(props.worktree.path, hash),
  );

  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(copyTimer));

  // Copy the FULL hash (CommitInfo.hash) — the abbreviated form is display-only.
  const copyHash = (commit: CommitInfo) => {
    void navigator.clipboard
      .writeText(commit.hash)
      .catch((e) => console.warn("clipboard.writeText failed", e));
    setCopiedHash(commit.hash);
    clearTimeout(copyTimer);
    copyTimer = setTimeout(() => setCopiedHash(null), 1200);
  };

  const toggle = (hash: string) => setExpandedHash((prev) => (prev === hash ? null : hash));

  // Newest-first commits are contiguous by calendar day, so a single linear
  // pass coalesces them into sticky-headed date sections.
  const groups = createMemo(() => {
    const now = new Date();
    const out: { key: string; label: string; commits: CommitInfo[] }[] = [];
    for (const commit of commits()) {
      const label = commitDateGroup(commit.timestamp, now);
      const last = out[out.length - 1];
      if (last && last.label === label) last.commits.push(commit);
      else out.push({ key: `${label}::${commit.hash}`, label, commits: [commit] });
    }
    return out;
  });

  const loadInitial = async () => {
    setLoading(true);
    setError(null);
    try {
      const page = await gitLog(props.worktree.path, 0, PAGE_SIZE);
      listGeneration += 1;
      setCommits(page);
      setExhausted(page.length < PAGE_SIZE);
      initialized = true;
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  const loadOlder = async () => {
    if (loading() || exhausted()) return;
    const generation = listGeneration;
    setLoading(true);
    setError(null);
    try {
      const page = await gitLog(props.worktree.path, commits().length, PAGE_SIZE);
      // A head-check replaced the list meanwhile: this page's offset belonged
      // to the old one.
      if (generation !== listGeneration) return;
      setCommits((prev) => [...prev, ...page]);
      setExhausted(page.length < PAGE_SIZE);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  // Cheap staleness probe: refetch the newest page and replace the list only
  // when the head commit moved, so scroll position and the open commit survive
  // a no-op check. Skipped while hidden — re-activation checks again anyway.
  const checkHead = async () => {
    if (!props.active || !initialized) return;
    try {
      const page = await gitLog(props.worktree.path, 0, PAGE_SIZE);
      if (page[0]?.hash !== commits()[0]?.hash) {
        listGeneration += 1;
        setCommits(page);
        setExhausted(page.length < PAGE_SIZE);
        setExpandedHash(null);
      }
    } catch {
      /* Keep showing the stale list — the next status change or explicit
         action retries. */
    }
  };
  const headCheck = createCoalescedTask(checkHead, HEAD_CHECK_DEBOUNCE_MS);
  onCleanup(() => headCheck.dispose());

  // First fetch on mount (the panel only mounts when first visited), then a
  // head-check on every re-activation.
  createEffect(() => {
    if (!props.active) return;
    if (!initialized) {
      void loadInitial();
      return;
    }
    headCheck.request();
  });

  // …and on every live status change while visible: a commit empties the
  // changes list and bumps `ahead`, so it virtually always lands here.
  createEffect(
    on(
      () => props.status,
      () => {
        if (props.active && initialized) headCheck.request();
      },
      { defer: true },
    ),
  );

  return (
    <div class="flex flex-col">
      <Show
        when={!(loading() && commits().length === 0)}
        fallback={
          <div class="flex items-center gap-1.5 px-1 py-1 font-mono text-[10px] text-foreground-dim">
            <LoaderIcon class="size-3 animate-spin" />
            <span>Loading history…</span>
          </div>
        }
      >
        <Show
          when={error() === null || commits().length > 0}
          fallback={
            <div class="px-1 py-1 font-mono text-[10px] text-destructive/80">
              <span class="line-clamp-2">{error()}</span>
              <button
                type="button"
                class="mt-0.5 text-foreground-dim hover:text-foreground"
                onClick={() => void loadInitial()}
              >
                Retry
              </button>
            </div>
          }
        >
          <Show
            when={commits().length > 0}
            fallback={
              <div class="px-1 py-1 font-mono text-[10px] italic text-foreground-dim">
                No commits yet
              </div>
            }
          >
            <For each={groups()}>
              {(group) => (
                <section>
                  {/* Day header, pinned below the view-tab bar (h-8 → top-8). */}
                  <h3 class="sticky top-8 z-20 bg-canvas px-2 pb-1 pt-3 font-sans text-[9px] font-semibold uppercase tracking-[0.08em] text-foreground-dim/70">
                    {group.label}
                  </h3>
                  <ul class="flex flex-col gap-px">
                    <For each={group.commits}>
                      {(commit) => {
                        const active = () => expandedHash() === commit.hash;
                        const merge = isMergeCommit(commit);
                        const conv = splitConventional(commit.subject ?? "");
                        return (
                          <li
                            class="group/commit overflow-hidden rounded-lg transition-colors duration-150"
                            classList={{ "bg-selected": active() }}
                          >
                            <button
                              type="button"
                              class="focus-ring flex min-h-[26px] w-full items-baseline gap-2 rounded-lg px-2 py-[5px] text-left text-[11px]"
                              classList={{ "hover:bg-hover": !active() }}
                              aria-expanded={active()}
                              title={`${commit.author} · ${commit.shortHash}`}
                              onClick={() => toggle(commit.hash)}
                            >
                              {/* Subject — truncates collapsed, wraps when open. */}
                              <span
                                class="min-w-0 flex-1 break-words leading-snug"
                                classList={{
                                  truncate: !active(),
                                  "text-foreground": active(),
                                  "text-foreground-dim": !active() && merge,
                                  "text-foreground-subtle group-hover/commit:text-foreground":
                                    !active() && !merge,
                                }}
                              >
                                {conv ? (
                                  <>
                                    <span class={typeAccentClass(conv.type)}>{conv.prefix}</span>{" "}
                                    {conv.rest}
                                  </>
                                ) : (
                                  commit.subject || "(no subject)"
                                )}
                              </span>
                              <Show when={commit.unpushed}>
                                <span
                                  class="shrink-0 font-mono text-[10px] text-foreground-subtle"
                                  title="Not pushed to upstream"
                                >
                                  ↑
                                </span>
                              </Show>
                              <span class="shrink-0 font-mono text-[10px] tabular-nums text-foreground-dim">
                                {formatRelativeShort(commit.timestamp)}
                              </span>
                            </button>

                            {/* Open: who and which commit, then date, diffstat
                                and files (no repeated subject). */}
                            <Show when={active()}>
                              <div class="flex items-center gap-1.5 px-2 pb-1 text-[10px] text-foreground-dim">
                                <span class="min-w-0 truncate">{commit.author}</span>
                                <span aria-hidden="true">·</span>
                                <span class="shrink-0 font-mono">{commit.shortHash}</span>
                                <button
                                  type="button"
                                  class="focus-ring flex size-4 shrink-0 items-center justify-center rounded hover:bg-hover hover:text-foreground"
                                  title={
                                    copiedHash() === commit.hash ? "Copied" : "Copy commit hash"
                                  }
                                  aria-label="Copy commit hash"
                                  onClick={() => copyHash(commit)}
                                >
                                  <CopyIcon
                                    class="size-3"
                                    classList={{ "text-success": copiedHash() === commit.hash }}
                                  />
                                </button>
                              </div>
                              <CommitDetailCard
                                commit={commit}
                                files={commitFiles()}
                                loading={commitFiles.loading}
                                error={Boolean(commitFiles.error)}
                                onOpenDiff={props.onOpenDiff}
                              />
                            </Show>
                          </li>
                        );
                      }}
                    </For>
                  </ul>
                </section>
              )}
            </For>
            <Show when={!exhausted()}>
              <button
                type="button"
                class="mt-2 h-7 w-full rounded-lg text-center text-[11px] text-foreground-dim hover:bg-hover hover:text-foreground disabled:opacity-50"
                disabled={loading()}
                onClick={() => void loadOlder()}
              >
                {loading() ? "Loading…" : "Load older commits"}
              </button>
            </Show>
            <Show when={error() !== null && commits().length > 0}>
              <div class="line-clamp-2 px-1 py-0.5 font-mono text-[10px] text-destructive/80">
                {error()}
              </div>
            </Show>
          </Show>
        </Show>
      </Show>
    </div>
  );
};
