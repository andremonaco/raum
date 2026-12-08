//! Shared constructors for every `git` subprocess raum spawns.
//!
//! Every invocation sets `GIT_OPTIONAL_LOCKS=0`. Without it, read-only-looking
//! commands (`git status`, `git diff`, …) opportunistically rewrite
//! `.git/index` to refresh the stat cache. That write feeds straight back into
//! the index watcher that triggers status recomputes — a perfect
//! self-oscillator — and can contend on `index.lock` with the user's own git
//! commands running in a pane.
//!
//! Use [`git_cmd`] when the repo is addressed by path (`git -C <path> …`) and
//! [`git_bare`] when the caller sets `current_dir` itself or runs git against
//! the inherited cwd. Both are synchronous `std::process::Command`s with no
//! time limit. [`git_output_timeout`] is the async variant for background
//! work that must not hang: it is built from [`git_cmd`] (so it inherits the
//! same environment) and kills git when the ceiling passes.

use std::process::{Command, Output};
use std::time::Duration;

/// A bare `git` command with optional locks disabled. The caller supplies the
/// repo context (`.current_dir(…)`, or the inherited cwd).
pub(crate) fn git_bare() -> Command {
    let mut cmd = Command::new("git");
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    cmd
}

/// A `git -C <path> …` command with optional locks disabled.
pub(crate) fn git_cmd(path: &str) -> Command {
    let mut cmd = git_bare();
    cmd.args(["-C", path]);
    cmd
}

/// Absolute path of the repository's shared `.git` directory — where a linked
/// worktree's index and refs live, outside the checkout itself.
pub(crate) fn git_common_dir(path: &str) -> Option<String> {
    let out = git_cmd(path)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !dir.is_empty()).then_some(dir)
}

/// The branch `origin/HEAD` names — what a pull request targets when it is
/// given no base. `main` when the clone never learnt it.
pub(crate) fn default_branch(path: &str) -> String {
    git_cmd(path)
        .args([
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| {
            let full = String::from_utf8_lossy(&out.stdout).trim().to_string();
            full.split_once('/').map(|(_, branch)| branch.to_string())
        })
        .filter(|branch| !branch.is_empty())
        .unwrap_or_else(|| "main".to_string())
}

/// Run `git -C <path> <args>` asynchronously, capturing stdout and stderr,
/// with a hard ceiling. A git that hangs (network filesystem, a stuck lock)
/// is killed when `limit` passes instead of pinning its caller forever.
///
/// `Err` means git never produced an exit status (spawn failure or timeout); a
/// non-zero exit comes back as `Ok` so callers can tell "not a repo" from
/// "could not ask". Only for read-only commands: a killed writer could leave
/// a lock file behind.
pub(crate) async fn git_output_timeout(
    path: &str,
    args: &[&str],
    limit: Duration,
) -> Result<Output, String> {
    let mut cmd = tokio::process::Command::from(git_cmd(path));
    // `kill_on_drop`: the timeout drops the `output()` future, which kills
    // the child rather than leaving it running unobserved.
    cmd.args(args).kill_on_drop(true);
    match tokio::time::timeout(limit, cmd.output()).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) => Err(format!("git {}: {e}", args.join(" "))),
        Err(_) => Err(format!("git {} timed out after {limit:?}", args.join(" "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn git_output_timeout_reports_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        // Not a repository: git runs and exits non-zero — that is `Ok`.
        let out = git_output_timeout(path, &["status"], Duration::from_secs(30))
            .await
            .unwrap();
        assert!(!out.status.success());
    }

    #[tokio::test]
    async fn git_output_timeout_kills_a_hung_git() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        // A shell alias that sleeps stands in for a git stuck on a network
        // filesystem.
        let started = std::time::Instant::now();
        let err = git_output_timeout(
            path,
            &["-c", "alias.hang=!sleep 20", "hang"],
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
