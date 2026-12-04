//! What the verify duties read from CI and git: a branch's workflow runs,
//! whether one commit includes another, a worktree's revision, and the
//! workflow files at a commit. Only `git` and `gh`, bounded in time; what
//! is read here goes to code only, never into a prompt.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use raum_core::doppel::duty::engine::{CiRun, Look, Reads, Seen};
use raum_core::doppel::duty::{Revision, parse_revision};
use serde_json::Value;

use super::super::watch::gh_json;
use crate::commands::github::gh;

/// Runs listed per branch.
const RUNS_LISTED: &str = "20";
/// One `git` call may take this long.
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Workflow files read per commit, and bytes kept of each.
const MAX_WORKFLOW_FILES: usize = 20;
const MAX_WORKFLOW_BYTES: usize = 64 * 1024;
/// Ancestry questions GitHub is asked per beat, for commits the clone does
/// not have.
const MAX_REMOTE_COMPARES: usize = 6;

/// Read what the duties stepped this beat asked for into `seen`: each
/// branch's runs, each worktree's revision, the workflow files at each
/// commit (read in the project root: worktrees share its objects).
pub(super) async fn gather(root: &Path, reads: &Reads, seen: &mut Seen) {
    for branch in &reads.branches {
        seen.ci.insert(branch.clone(), runs(root, branch).await);
    }
    for worktree in &reads.worktrees {
        seen.worktrees
            .insert(worktree.clone(), revision(Path::new(worktree)).await);
    }
    for head in &reads.workflow_heads {
        seen.workflows
            .insert(head.clone(), workflow_files(root, head).await);
    }
}

/// Whether each `(base, head)` head includes its base, into
/// `seen.contains`. What neither git nor GitHub can answer stays out.
pub(super) async fn gather_pairs(root: &Path, pairs: &[(String, String)], seen: &mut Seen) {
    let mut remote = 0;
    for (base, head) in pairs {
        if let Some(includes) = contains(root, base, head, &mut remote).await {
            seen.contains.insert((base.clone(), head.clone()), includes);
        }
    }
}

/// The newest runs on `branch`, newest first, as `gh run list` reports
/// them; why not, when GitHub could not be asked.
pub(super) async fn runs(root: &Path, branch: &str) -> Look<Vec<CiRun>> {
    let out = gh::run(
        root,
        &[
            "run",
            "list",
            "--branch",
            branch,
            "--limit",
            RUNS_LISTED,
            "--json",
            "workflowName,status,conclusion,url,headSha,event",
        ],
    )
    .await;
    match gh_json(out) {
        Ok(json) => Look::Seen(parse_runs(&json)),
        Err(why) => Look::Blind(why),
    }
}

pub(super) fn parse_runs(json: &Value) -> Vec<CiRun> {
    let text = |run: &Value, key: &str| {
        run.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    json.as_array()
        .into_iter()
        .flatten()
        .map(|run| CiRun {
            workflow: text(run, "workflowName"),
            head_sha: text(run, "headSha"),
            status: text(run, "status").to_ascii_lowercase(),
            conclusion: text(run, "conclusion").to_ascii_lowercase(),
            url: text(run, "url"),
            event: text(run, "event"),
        })
        .filter(|run| !run.workflow.is_empty())
        .collect()
}

/// Whether `head` includes `base`: `git merge-base --is-ancestor` first;
/// for a commit the clone does not have, GitHub's compare (`identical` or
/// `ahead`), at most [`MAX_REMOTE_COMPARES`] times a beat. `None` when
/// neither can say.
async fn contains(root: &Path, base: &str, head: &str, remote: &mut usize) -> Option<bool> {
    if base == head {
        return Some(true);
    }
    match git_status(root, &["merge-base", "--is-ancestor", base, head]).await {
        Some(0) => return Some(true),
        Some(1) => return Some(false),
        _ => {}
    }
    if *remote >= MAX_REMOTE_COMPARES {
        return None;
    }
    *remote += 1;
    let path = format!("repos/{{owner}}/{{repo}}/compare/{base}...{head}");
    let out = gh::run(root, &["api", &path, "--jq", ".status"])
        .await
        .ok()?;
    if !out.ok {
        return None;
    }
    match out.stdout.trim() {
        "identical" | "ahead" => Some(true),
        "behind" | "diverged" => Some(false),
        _ => None,
    }
}

/// The worktree's branch, head and whether it has uncommitted work;
/// [`Look::Gone`] when the directory is no longer there.
pub(super) async fn revision(path: &Path) -> Look<Revision> {
    if !path.is_dir() {
        return Look::Gone;
    }
    let Some((Some(0), out)) = git(
        path,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ],
    )
    .await
    else {
        return Look::Blind(format!("git could not read {}", path.display()));
    };
    match parse_revision(&String::from_utf8_lossy(&out)) {
        Some(revision) => Look::Seen(revision),
        None => Look::Blind(format!("{} has no commit", path.display())),
    }
}

/// The workflow files (`.github/workflows/*.yml`, `*.yaml`) at `head`, as
/// `(path, text)`: at most [`MAX_WORKFLOW_FILES`], each cut at
/// [`MAX_WORKFLOW_BYTES`]. [`Look::Gone`] when the commit is not in the
/// repository (rebased or amended away).
pub(super) async fn workflow_files(cwd: &Path, head: &str) -> Look<Vec<(String, String)>> {
    let commit = format!("{head}^{{commit}}");
    match git_status(cwd, &["cat-file", "-e", &commit]).await {
        Some(0) => {}
        Some(_) => return Look::Gone,
        None => return Look::Blind("git did not answer".to_string()),
    }
    let Some((Some(0), listed)) =
        git(cwd, &["ls-tree", "--name-only", head, ".github/workflows/"]).await
    else {
        return Look::Blind(format!("git could not list the workflows at {head}"));
    };
    let listed = String::from_utf8_lossy(&listed);
    let paths: Vec<&str> = listed
        .lines()
        .map(str::trim)
        .filter(|p| {
            Path::new(p)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("yml") || e.eq_ignore_ascii_case("yaml"))
        })
        .take(MAX_WORKFLOW_FILES)
        .collect();
    let mut files = Vec::new();
    for path in paths {
        let object = format!("{head}:{path}");
        let Some((Some(0), mut text)) = git(cwd, &["show", &object]).await else {
            return Look::Blind(format!("git could not read {path} at {head}"));
        };
        text.truncate(MAX_WORKFLOW_BYTES);
        files.push((
            path.to_string(),
            String::from_utf8_lossy(&text).into_owned(),
        ));
    }
    Look::Seen(files)
}

/// `git` in `cwd`: its exit code and stdout. `None` when it could not be
/// started or did not finish in [`GIT_TIMEOUT`].
async fn git(cwd: &Path, args: &[&str]) -> Option<(Option<i32>, Vec<u8>)> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    Some((out.status.code(), out.stdout))
}

/// `git`'s exit code alone ([`git`] keeps it, unlike the service's helper).
async fn git_status(cwd: &Path, args: &[&str]) -> Option<i32> {
    git(cwd, args).await?.0
}
