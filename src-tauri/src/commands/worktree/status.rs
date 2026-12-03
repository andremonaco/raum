//! §9.1 — worktree status compute. One status pass = two *parallel* git
//! subprocesses (`git status --porcelain=v2 -z` + `git diff --numstat -z`),
//! parsed by the pure functions in [`super::git_parse`]. Recomputes are
//! driven by the backend status service (`super::status_service`) on
//! subscribe/mutation/watcher/focus triggers plus a slow fallback tick — the
//! frontend no longer polls.
//!
//! Each subprocess (status, numstat, and the occasional `git stash list`) runs
//! under [`STATUS_GIT_TIMEOUT`] and is killed when it passes; a pass with a
//! timed-out call fails as a whole instead of reporting a half-empty status.
//!
//! Every invocation sets `GIT_OPTIONAL_LOCKS=0`: without it `git status`
//! opportunistically rewrites `.git/index` (stat-cache refresh), which would
//! feed back into the index watcher that triggers recomputes — a perfect
//! self-oscillator — and can contend on `index.lock` with the user's own git
//! commands running in a pane.
//!
//! `--untracked-files=all` is kept deliberately: the sidebar needs individual
//! untracked paths, and with event-driven recomputes (instead of the old
//! 2 s × N-rows poll storm) the full-scan cost is paid rarely.

use std::collections::HashMap;
use std::time::Duration;

use super::git_parse::{PorcelainStatus, assemble_status, parse_numstat_z, parse_porcelain_v2_z};
use super::types::WorktreeStatus;
/// Every git subprocess in raum goes through [`crate::git::git_cmd`], which
/// disables optional locks (see that module for why the flag is load-bearing);
/// [`git_output_timeout`] is built from it.
use crate::git::{git_cmd, git_output_timeout};

/// Hard ceiling for each git subprocess of a status pass. A git that hangs
/// (network filesystem, stuck lock) is killed and the recompute fails, so the
/// status service's per-path task is never pinned: the previous status stays
/// on screen and the next trigger retries.
const STATUS_GIT_TIMEOUT: Duration = Duration::from_secs(30);

/// Run + parse the porcelain status. `Ok(None)` means git exited non-zero —
/// usually "not a git repository" because the worktree dir was deleted out
/// from under us; callers degrade to a clean default rather than poisoning
/// the sidebar with an error row. `Err`: git never answered (spawn failure,
/// timeout).
async fn run_porcelain_status(path: &str) -> Result<Option<PorcelainStatus>, String> {
    let output = git_output_timeout(
        path,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=all",
            "-z",
        ],
        STATUS_GIT_TIMEOUT,
    )
    .await?;
    if !output.status.success() {
        return Ok(None);
    }
    Ok(Some(parse_porcelain_v2_z(&output.stdout)))
}

/// Run + parse `git diff --numstat HEAD`. A non-zero exit (unborn HEAD on a
/// brand-new repo) degrades to an empty map → totals 0/0, per-file counts
/// `None`. `Err`: git never answered — reporting 0/0 then would be a lie.
async fn run_numstat(path: &str) -> Result<HashMap<String, (Option<u32>, Option<u32>)>, String> {
    let out = git_output_timeout(
        path,
        &["diff", "--numstat", "-z", "-M", "HEAD"],
        STATUS_GIT_TIMEOUT,
    )
    .await?;
    Ok(if out.status.success() {
        parse_numstat_z(&out.stdout)
    } else {
        HashMap::new()
    })
}

/// One full status computation for the worktree at `path`.
///
/// `cached_stash`: pass a cached count to skip the `git stash list`
/// subprocess (the status service holds one with a TTL); `None` recounts.
/// `Err` when any of the git calls never answered (spawn failure, or
/// [`STATUS_GIT_TIMEOUT`]).
pub(super) async fn compute_status(
    path: &str,
    cached_stash: Option<u32>,
) -> Result<WorktreeStatus, String> {
    let (porcelain, numstat) = tokio::join!(run_porcelain_status(path), run_numstat(path));
    let Some(porcelain) = porcelain? else {
        return Ok(WorktreeStatus::default());
    };
    let numstat = numstat?;

    let stash_count = match (cached_stash, porcelain.branch.as_deref()) {
        (Some(n), _) => n,
        (None, Some(branch)) => count_stash_for_branch(path, branch).await?,
        (None, None) => 0,
    };

    Ok(assemble_status(porcelain, &numstat, stash_count))
}

/// Cheap dirty probe for merge guards: porcelain v1 emptiness. Includes
/// untracked files (default mode), matching what the full status reports as
/// `dirty`. Synchronous — call from the blocking pool.
pub(super) fn is_dirty(path: &str) -> bool {
    git_cmd(path)
        .args(["status", "--porcelain", "-z"])
        .output()
        .is_ok_and(|o| o.status.success() && !o.stdout.is_empty())
}

/// One-shot status fetch. Kept for consumers that need a fresh value outside
/// the subscription stream (delete-worktree modal, startup pre-warm).
#[tauri::command]
pub async fn worktree_status(path: String) -> Result<WorktreeStatus, String> {
    compute_status(&path, None).await
}

/// Batch variant of [`worktree_status`]. Off the hot path since the status
/// service took over live updates — used by the startup pre-warm only.
///
/// A path whose git never answered (timeout, spawn failure) is left out of
/// the map rather than reported clean: the sidebar then shows it as still
/// loading, which is true, instead of a 0/0 diffstat, which is not.
#[tauri::command]
pub async fn worktree_status_batch(
    paths: Vec<String>,
) -> Result<HashMap<String, WorktreeStatus>, String> {
    batch_statuses(
        paths,
        |path| async move { compute_status(&path, None).await },
    )
    .await
}

/// [`worktree_status_batch`] with the per-path computation passed in, so the
/// skip-on-failure rule is testable without a hung git.
async fn batch_statuses<F, Fut>(
    paths: Vec<String>,
    compute: F,
) -> Result<HashMap<String, WorktreeStatus>, String>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = Result<WorktreeStatus, String>> + Send + 'static,
{
    let mut tasks = tokio::task::JoinSet::new();
    for path in paths {
        let status = compute(path.clone());
        tasks.spawn(async move { (path, status.await) });
    }

    let mut out = HashMap::new();
    while let Some(result) = tasks.join_next().await {
        let (path, status) = result.map_err(|e| format!("join: {e}"))?;
        match status {
            Ok(status) => {
                out.insert(path, status);
            }
            Err(e) => tracing::warn!(path = %path, error = %e, "worktree_status_batch: skipped"),
        }
    }
    Ok(out)
}

/// Count the stash entries whose `WIP on <branch>` / `On <branch>` header
/// matches `branch`. `git stash list` is repo-wide, but each entry records
/// the branch it was stashed from, so we filter client-side. A non-zero exit
/// counts as no stashes; `Err`: git never answered.
async fn count_stash_for_branch(path: &str, branch: &str) -> Result<u32, String> {
    let out = git_output_timeout(path, &["stash", "list"], STATUS_GIT_TIMEOUT).await?;
    if !out.status.success() {
        return Ok(0);
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let wip_tag = format!("WIP on {branch}:");
    let on_tag = format!("On {branch}:");
    let n = s
        .lines()
        .filter(|l| l.contains(&wip_tag) || l.contains(&on_tag))
        .count();
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path whose git never answered is left out, never reported clean.
    #[tokio::test]
    async fn batch_leaves_out_a_path_whose_git_timed_out() {
        let dirty = WorktreeStatus {
            dirty: true,
            insertions: 3,
            ..WorktreeStatus::default()
        };
        let expected = dirty.clone();
        let out = batch_statuses(vec!["/ok".into(), "/hung".into()], move |path| {
            let dirty = dirty.clone();
            async move {
                if path == "/hung" {
                    Err("git status timed out after 30s".to_string())
                } else {
                    Ok(dirty)
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out.get("/ok"), Some(&expected));
        assert!(!out.contains_key("/hung"));
    }
}
