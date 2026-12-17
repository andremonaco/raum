//! Repo merge policy and one-click merge.
//!
//! The policy lookup tells the merge sheet which methods the repo actually
//! allows, whether it deletes the head branch on merge, and whether auto-merge
//! is switched on — a sheet that offers a method GitHub will reject is worse
//! than no sheet at all.
//!
//! The merge itself is `gh pr merge`. A refusal (blocked by a review, a failing
//! required check, a conflict) comes back as `ok: false` with gh's own message
//! rather than as an error, so the UI can show the blocker verbatim instead of
//! paraphrasing it. On success both the PR chip and the worktree's ahead/behind
//! counters are nudged so neither waits for its next tick.
//!
//! `--delete-branch` is never passed to `gh pr merge`: when the cwd has the
//! PR's head branch checked out, gh checks out the base branch, pulls it and
//! deletes the local branch — several seconds of network I/O that silently
//! rewrites a raum-managed checkout. The remote branch is deleted with one
//! REST call instead, and the local branch is left alone.

use std::path::Path;

use tracing::{info, warn};

use super::gh;
use super::types::{MergeMethod, MergeOutcome, MergePolicy, RawRepo};
use crate::commands::worktree::{RefreshCause, service_handle as status_service_handle};
use crate::state::AppHandleState;

pub(crate) enum DependabotMergeOutcome {
    Waiting,
    Merged,
}

/// Merge exactly the green head that doppel polled.
pub(crate) async fn merge_dependabot_pr(
    root: &Path,
    number: u64,
    url: &str,
    head: &str,
    allowed: impl Fn() -> bool,
) -> Result<DependabotMergeOutcome, String> {
    merge_at_head(root, number, url, head, allowed).await
}

/// Merge the pull request of doppel's own fix at exactly `head`, the commit
/// raum pushed, if `allowed` still says so when it runs (squash; GitHub
/// enforces the branch's protection).
pub(crate) async fn merge_own_fix(
    root: &Path,
    number: u64,
    url: &str,
    head: &str,
    allowed: impl Fn() -> bool,
) -> Result<DependabotMergeOutcome, String> {
    merge_at_head(root, number, url, head, allowed).await
}

/// Merge the pull request that reverts one of doppel's merges, opened on
/// the developer's Undo, at exactly `head` (the commit GitHub made for it),
/// if `allowed` still says so when it runs.
pub(crate) async fn merge_revert(
    root: &Path,
    number: u64,
    url: &str,
    head: &str,
    allowed: impl Fn() -> bool,
) -> Result<DependabotMergeOutcome, String> {
    merge_at_head(root, number, url, head, allowed).await
}

/// The pull request GitHub opened to revert a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedRevert {
    pub number: u64,
    pub url: String,
    pub head_sha: String,
}

/// Open the pull request that reverts merged pull request `number`
/// (GitHub's own Revert, `revertPullRequest`), if `allowed` still says so
/// when it runs. `Ok(None)`: not opened, as `allowed` said.
pub(crate) async fn open_revert(
    root: &Path,
    number: u64,
    url: &str,
    allowed: impl Fn() -> bool,
) -> Result<Option<OpenedRevert>, String> {
    let remote = dependabot_remote(url, number).ok_or("invalid pull request URL")?;
    let endpoint = format!("repos/{}/{}/pulls/{number}", remote.owner, remote.repo);
    let out = gh::run(
        root,
        &[
            "api",
            "--hostname",
            &remote.host,
            &endpoint,
            "--jq",
            ".node_id",
        ],
    )
    .await?;
    let node = out.stdout.trim();
    if !out.ok || node.is_empty() {
        return Err(out
            .stderr
            .lines()
            .next()
            .unwrap_or("the pull request could not be read")
            .to_string());
    }
    let query = "query=mutation($id: ID!) { revertPullRequest(input: {pullRequestId: $id}) \
                 { revertPullRequest { number url headRefOid } } }";
    let id = format!("id={node}");
    let args = [
        "api",
        "--hostname",
        &remote.host,
        "graphql",
        "-f",
        query,
        "-f",
        &id,
    ];
    let Some(out) = gh::run_if(root, &args, || Ok(allowed())).await? else {
        return Ok(None);
    };
    if !out.ok {
        return Err(out
            .stderr
            .lines()
            .next()
            .unwrap_or("gh refused")
            .to_string());
    }
    opened_revert(&out.stdout)
        .map(Some)
        .ok_or_else(|| "GitHub did not open the revert".to_string())
}

fn opened_revert(stdout: &str) -> Option<OpenedRevert> {
    let json: serde_json::Value = serde_json::from_str(stdout).ok()?;
    let pr = json.pointer("/data/revertPullRequest/revertPullRequest")?;
    Some(OpenedRevert {
        number: pr.get("number")?.as_u64()?,
        url: pr.get("url")?.as_str()?.to_string(),
        head_sha: pr.get("headRefOid")?.as_str()?.to_string(),
    })
}

/// The newest commits on the default branch of the repository of pull
/// request `number` (`url`): each one's message and commit time (ms).
pub(crate) async fn default_branch_commits(
    root: &Path,
    number: u64,
    url: &str,
) -> Result<Vec<(String, u64)>, String> {
    let remote = dependabot_remote(url, number).ok_or("invalid pull request URL")?;
    let endpoint = format!(
        "repos/{}/{}/commits?per_page=100",
        remote.owner, remote.repo
    );
    let out = gh::run(
        root,
        &[
            "api",
            "--hostname",
            &remote.host,
            &endpoint,
            "--jq",
            "[.[] | {message: .commit.message, at: .commit.committer.date}]",
        ],
    )
    .await?;
    if !out.ok {
        return Err(out
            .stderr
            .lines()
            .next()
            .unwrap_or("gh refused")
            .to_string());
    }
    Ok(commits_of(&out.stdout))
}

fn commits_of(stdout: &str) -> Vec<(String, u64)> {
    serde_json::from_str::<Vec<serde_json::Value>>(stdout)
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            let at = raum_core::usage::time::parse_rfc3339_ms(c.get("at")?.as_str()?)?;
            Some((
                c.get("message")?.as_str()?.to_string(),
                u64::try_from(at).ok()?,
            ))
        })
        .collect()
}

/// Where a pull request stands, read by its URL: `state` (`OPEN`,
/// `MERGED`, `CLOSED`), its head and its checks' rollup.
pub(crate) async fn pr_state(
    root: &Path,
    number: u64,
    url: &str,
) -> Result<(String, String, serde_json::Value), String> {
    dependabot_remote(url, number).ok_or("invalid pull request URL")?;
    let out = gh::run(
        root,
        &[
            "pr",
            "view",
            url,
            "--json",
            "state,headRefOid,statusCheckRollup",
        ],
    )
    .await?;
    if !out.ok {
        return Err(out
            .stderr
            .lines()
            .next()
            .unwrap_or("gh refused")
            .to_string());
    }
    let mut json: serde_json::Value =
        serde_json::from_str(&out.stdout).map_err(|e| e.to_string())?;
    let text = |json: &serde_json::Value, key: &str| {
        json.get(key)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Ok((
        text(&json, "state"),
        text(&json, "headRefOid"),
        json.get_mut("statusCheckRollup")
            .map(serde_json::Value::take)
            .unwrap_or_default(),
    ))
}

// ---- grouped Dependabot updates ---------------------------------------------

/// The branches doppel makes on GitHub to merge several Dependabot updates
/// together: the only ones it creates, merges into and deletes there.
pub(crate) const GROUP_BRANCH_PREFIX: &str = "doppel/dependency-updates-";

/// What a group needs to know of the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupRepo {
    pub default_branch: String,
    /// The default branch's commit now: where the group starts.
    pub base_sha: String,
    /// The repository allows merge commits: a group merged with one marks
    /// each update's own pull request merged too.
    pub merge_commits: bool,
}

/// What merging one update into the group's branch came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Folded {
    /// The branch is at this merge commit now.
    Merged(String),
    /// It conflicts with what is in the group: left out.
    Conflict,
    /// Its changes are in the branch already.
    Nothing,
}

/// The pull request doppel opened for a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedGroup {
    pub number: u64,
    pub url: String,
    pub head_sha: String,
}

/// The repository of pull request `url`.
fn repo_of(url: &str) -> Option<gh::Remote> {
    let number = url.rsplit_once("/pull/")?.1.parse().ok()?;
    dependabot_remote(url, number)
}

fn group_branch(branch: &str) -> Result<&str, String> {
    match branch.strip_prefix(GROUP_BRANCH_PREFIX) {
        Some(rest) if !rest.is_empty() && !rest.contains(['/', ' ', '.']) => Ok(branch),
        _ => Err(format!("`{branch}` is not a group branch")),
    }
}

/// The first line of what gh said on failure.
fn refused(out: &gh::GhOut) -> String {
    out.stderr
        .lines()
        .next()
        .unwrap_or("gh refused")
        .to_string()
}

/// The repository of Dependabot pull request `url`, as a group needs it.
pub(crate) async fn group_repo(root: &Path, url: &str) -> Result<GroupRepo, String> {
    let remote = repo_of(url).ok_or("invalid pull request URL")?;
    let repo = format!("repos/{}/{}", remote.owner, remote.repo);
    let out = gh::run(
        root,
        &[
            "api",
            "--hostname",
            &remote.host,
            &repo,
            "--jq",
            "[.default_branch, .allow_merge_commit]",
        ],
    )
    .await?;
    if !out.ok {
        return Err(refused(&out));
    }
    let (default_branch, merge_commits) =
        serde_json::from_str::<(String, Option<bool>)>(out.stdout.trim())
            .map_err(|e| e.to_string())?;
    let branch = format!("{repo}/git/ref/heads/{default_branch}");
    let out = gh::run(
        root,
        &[
            "api",
            "--hostname",
            &remote.host,
            &branch,
            "--jq",
            ".object.sha",
        ],
    )
    .await?;
    let base_sha = out.stdout.trim().to_string();
    if !out.ok || base_sha.is_empty() {
        return Err(refused(&out));
    }
    Ok(GroupRepo {
        default_branch,
        base_sha,
        merge_commits: merge_commits.unwrap_or(true),
    })
}

/// Make group branch `branch` at `sha` on GitHub, if `allowed` still says
/// so when it runs. `Ok(false)`: not made, as `allowed` said.
pub(crate) async fn create_group_branch(
    root: &Path,
    url: &str,
    branch: &str,
    sha: &str,
    allowed: impl Fn() -> bool,
) -> Result<bool, String> {
    let remote = repo_of(url).ok_or("invalid pull request URL")?;
    let branch = group_branch(branch)?;
    let endpoint = format!("repos/{}/{}/git/refs", remote.owner, remote.repo);
    let refname = format!("ref=refs/heads/{branch}");
    let sha = format!("sha={sha}");
    let args = [
        "api",
        "--hostname",
        &remote.host,
        "-X",
        "POST",
        &endpoint,
        "-f",
        &refname,
        "-f",
        &sha,
    ];
    finished(gh::run_if(root, &args, || Ok(allowed())).await?)
}

/// Merge commit `head` (one Dependabot update's head) into group branch
/// `branch` on GitHub, if `allowed` still says so when it runs.
/// `Ok(None)`: not asked, as `allowed` said.
pub(crate) async fn fold_into_group(
    root: &Path,
    url: &str,
    branch: &str,
    head: &str,
    message: &str,
    allowed: impl Fn() -> bool,
) -> Result<Option<Folded>, String> {
    let remote = repo_of(url).ok_or("invalid pull request URL")?;
    let branch = group_branch(branch)?;
    let endpoint = format!("repos/{}/{}/merges", remote.owner, remote.repo);
    let base = format!("base={branch}");
    let head = format!("head={head}");
    let message = format!("commit_message={message}");
    let args = [
        "api",
        "--hostname",
        &remote.host,
        "-X",
        "POST",
        &endpoint,
        "-f",
        &base,
        "-f",
        &head,
        "-f",
        &message,
        "--jq",
        ".sha",
    ];
    let Some(out) = gh::run_if(root, &args, || Ok(allowed())).await? else {
        return Ok(None);
    };
    Ok(Some(folded(&out)?))
}

fn folded(out: &gh::GhOut) -> Result<Folded, String> {
    if out.ok {
        let sha = out.stdout.trim();
        // 204: nothing to merge, and no body.
        return Ok(if sha.is_empty() {
            Folded::Nothing
        } else {
            Folded::Merged(sha.to_string())
        });
    }
    if out.stderr.contains("HTTP 409") {
        return Ok(Folded::Conflict);
    }
    Err(refused(out))
}

/// Open the group's pull request from `branch` into `base`, if `allowed`
/// still says so when it runs. `Ok(None)`: not opened, as `allowed` said.
pub(crate) async fn open_group_pr(
    root: &Path,
    url: &str,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
    allowed: impl Fn() -> bool,
) -> Result<Option<OpenedGroup>, String> {
    let remote = repo_of(url).ok_or("invalid pull request URL")?;
    let branch = group_branch(branch)?;
    let endpoint = format!("repos/{}/{}/pulls", remote.owner, remote.repo);
    let head = format!("head={branch}");
    let base = format!("base={base}");
    let title = format!("title={title}");
    let body = format!("body={body}");
    let args = [
        "api",
        "--hostname",
        &remote.host,
        "-X",
        "POST",
        &endpoint,
        "-f",
        &head,
        "-f",
        &base,
        "-f",
        &title,
        "-f",
        &body,
        "--jq",
        "[.number, .html_url, .head.sha]",
    ];
    let Some(out) = gh::run_if(root, &args, || Ok(allowed())).await? else {
        return Ok(None);
    };
    if !out.ok {
        return Err(refused(&out));
    }
    let (number, url, head_sha) = serde_json::from_str::<(u64, String, String)>(out.stdout.trim())
        .map_err(|e| e.to_string())?;
    Ok(Some(OpenedGroup {
        number,
        url,
        head_sha,
    }))
}

/// Close the group's pull request `number` (`url`) and delete its branch,
/// if `allowed` still says so when it runs. `Ok(false)`: not closed.
pub(crate) async fn close_group(
    root: &Path,
    number: u64,
    url: &str,
    branch: &str,
    allowed: impl Fn() -> bool,
) -> Result<bool, String> {
    let remote = dependabot_remote(url, number).ok_or("invalid pull request URL")?;
    let branch = group_branch(branch)?;
    let pull = format!("repos/{}/{}/pulls/{number}", remote.owner, remote.repo);
    let args = [
        "api",
        "--hostname",
        &remote.host,
        "-X",
        "PATCH",
        &pull,
        "-f",
        "state=closed",
    ];
    if !finished(gh::run_if(root, &args, || Ok(allowed())).await?)? {
        return Ok(false);
    }
    delete_branch(root, &remote, branch).await;
    Ok(true)
}

/// Delete group branch `branch` that never got its pull request (fewer
/// than two updates went in, or opening it failed).
pub(crate) async fn delete_group_branch(root: &Path, url: &str, branch: &str) {
    let (Some(remote), Ok(branch)) = (repo_of(url), group_branch(branch)) else {
        return;
    };
    delete_branch(root, &remote, branch).await;
}

async fn delete_branch(root: &Path, remote: &gh::Remote, branch: &str) {
    let refname = format!(
        "repos/{}/{}/git/refs/heads/{branch}",
        remote.owner, remote.repo
    );
    match gh::run(
        root,
        &["api", "--hostname", &remote.host, "-X", "DELETE", &refname],
    )
    .await
    {
        // A branch GitHub already deleted is fine.
        Ok(out) if out.ok || out.stderr.contains("Reference does not exist") => {}
        Ok(out) => warn!(error = %refused(&out), "doppel: deleting a group branch failed"),
        Err(e) => warn!(error = %e, "doppel: deleting a group branch failed"),
    }
}

/// Merge the group's pull request at exactly `head`: with a merge commit
/// when the repository allows one, so GitHub marks each update merged too;
/// else squashed. If `allowed` still says so when it runs.
pub(crate) async fn merge_group(
    root: &Path,
    number: u64,
    url: &str,
    head: &str,
    merge_commits: bool,
    allowed: impl Fn() -> bool,
) -> Result<DependabotMergeOutcome, String> {
    let method = if merge_commits { "merge" } else { "squash" };
    merge_with(root, number, url, head, method, allowed).await
}

async fn merge_at_head(
    root: &Path,
    number: u64,
    url: &str,
    head: &str,
    allowed: impl Fn() -> bool,
) -> Result<DependabotMergeOutcome, String> {
    merge_with(root, number, url, head, "squash", allowed).await
}

async fn merge_with(
    root: &Path,
    number: u64,
    url: &str,
    head: &str,
    method: &str,
    allowed: impl Fn() -> bool,
) -> Result<DependabotMergeOutcome, String> {
    if head.is_empty() {
        return Err("pull request has no polled head".to_string());
    }
    let remote = dependabot_remote(url, number).ok_or("invalid pull request URL")?;
    if !allowed() {
        return Ok(DependabotMergeOutcome::Waiting);
    }
    let endpoint = format!(
        "repos/{}/{}/pulls/{number}/merge",
        remote.owner, remote.repo
    );
    let sha = format!("sha={head}");
    let method = format!("merge_method={method}");
    // The merge endpoint checks the SHA atomically and can only merge now.
    // A branch requiring a merge queue may refuse this request.
    let Some(out) = gh::run_if(
        root,
        &[
            "api",
            "--hostname",
            &remote.host,
            "-X",
            "PUT",
            &endpoint,
            "-f",
            &sha,
            "-f",
            &method,
        ],
        || Ok(allowed()),
    )
    .await?
    else {
        return Ok(DependabotMergeOutcome::Waiting);
    };
    if !out.ok {
        return Err(out
            .stderr
            .lines()
            .next()
            .unwrap_or("gh refused")
            .to_string());
    }
    if serde_json::from_str::<serde_json::Value>(&out.stdout)
        .ok()
        .and_then(|json| json.get("merged")?.as_bool())
        == Some(true)
    {
        Ok(DependabotMergeOutcome::Merged)
    } else {
        Err("GitHub did not confirm the merge".to_string())
    }
}

/// The one comment doppel ever writes on GitHub, and only on a Dependabot
/// pull request: Dependabot's own command to rebase it. Never other text.
pub(crate) const DEPENDABOT_REBASE: &str = "@dependabot rebase";

/// Ask Dependabot to rebase pull request `number` (the comment
/// [`DEPENDABOT_REBASE`]), if `allowed` still says so when it runs.
/// `Ok(false)`: not asked, as `allowed` said.
pub(crate) async fn ask_dependabot_rebase(
    root: &Path,
    number: u64,
    url: &str,
    allowed: impl Fn() -> bool,
) -> Result<bool, String> {
    let remote = dependabot_remote(url, number).ok_or("invalid Dependabot pull request URL")?;
    let endpoint = format!(
        "repos/{}/{}/issues/{number}/comments",
        remote.owner, remote.repo
    );
    let body = format!("body={DEPENDABOT_REBASE}");
    let args = [
        "api",
        "--hostname",
        &remote.host,
        "-X",
        "POST",
        &endpoint,
        "-f",
        &body,
    ];
    finished(gh::run_if(root, &args, || Ok(allowed())).await?)
}

/// Run the failed jobs of Actions run `run_id` again, in the repository of
/// Dependabot pull request `number`, if `allowed` still says so when it
/// runs. `Ok(false)`: not run, as `allowed` said.
pub(crate) async fn rerun_failed_jobs(
    root: &Path,
    number: u64,
    url: &str,
    run_id: u64,
    allowed: impl Fn() -> bool,
) -> Result<bool, String> {
    let remote = dependabot_remote(url, number).ok_or("invalid Dependabot pull request URL")?;
    let endpoint = format!(
        "repos/{}/{}/actions/runs/{run_id}/rerun-failed-jobs",
        remote.owner, remote.repo
    );
    let args = ["api", "--hostname", &remote.host, "-X", "POST", &endpoint];
    finished(gh::run_if(root, &args, || Ok(allowed())).await?)
}

/// `Ok(true)` when gh ran and succeeded, `Ok(false)` when it did not run.
fn finished(out: Option<gh::GhOut>) -> Result<bool, String> {
    match out {
        None => Ok(false),
        Some(out) if out.ok => Ok(true),
        Some(out) => Err(out
            .stderr
            .lines()
            .next()
            .unwrap_or("gh refused")
            .to_string()),
    }
}

fn dependabot_remote(url: &str, number: u64) -> Option<gh::Remote> {
    let url = tauri::Url::parse(url).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let parts: Vec<_> = url.path_segments()?.collect();
    let [owner, repo, "pull", pr_number] = parts.as_slice() else {
        return None;
    };
    if pr_number.parse::<u64>().ok()? != number || owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(gh::Remote {
        host: url.host_str()?.to_string(),
        owner: (*owner).to_string(),
        repo: (*repo).to_string(),
    })
}

/// Which merge methods this repo allows, and what it defaults to.
#[tauri::command]
pub async fn github_merge_policy(path: String) -> Result<MergePolicy, String> {
    // REST rather than `gh repo view --json`: the latter has no auto-merge
    // field. `{owner}/{repo}` is expanded by gh from the cwd's origin remote.
    let raw: RawRepo = gh::json(Path::new(&path), &["api", "repos/{owner}/{repo}"])
        .await?
        .unwrap_or_default();
    Ok(raw.into_policy())
}

/// Merge pull request `number`. `auto` queues the merge for when the checks
/// pass (`gh pr merge --auto`) instead of merging now. `delete_branch` removes
/// the remote `head_ref` after an immediate merge; with `auto` the repo's own
/// delete-on-merge policy applies, exactly as with `gh pr merge --auto`.
#[tauri::command]
pub async fn github_pr_merge(
    state: tauri::State<'_, AppHandleState>,
    path: String,
    number: u64,
    method: MergeMethod,
    head_ref: String,
    delete_branch: bool,
    auto: bool,
) -> Result<MergeOutcome, String> {
    let number = number.to_string();
    let mut args = vec!["pr", "merge", &number, method.flag()];
    if auto {
        args.push("--auto");
    }
    let out = gh::run(Path::new(&path), &args).await?;
    // gh reports success on stderr ("✓ Merged pull request #12") and failures
    // there too; prefer whichever stream actually said something.
    let message = if out.stderr.is_empty() {
        out.stdout.trim().to_string()
    } else {
        out.stderr.clone()
    };
    if !out.ok {
        return Ok(MergeOutcome {
            ok: false,
            auto_merge_enabled: false,
            message,
        });
    }

    info!(path = %path, number = %number, auto, "github: merged pull request");
    if delete_branch && !auto {
        let git_ref = format!("repos/{{owner}}/{{repo}}/git/refs/heads/{head_ref}");
        let del = gh::run(Path::new(&path), &["api", "-X", "DELETE", &git_ref]).await?;
        // 422 "Reference does not exist": the repo's delete-on-merge policy
        // already removed it. Anything else is logged, not surfaced — the
        // merge itself has landed and a leftover branch is harmless.
        if !del.ok && !del.stderr.contains("Reference does not exist") {
            warn!(path = %path, head_ref, error = %del.stderr, "github: remote branch delete failed");
        }
    }
    // Both the chip and the sidebar's ahead/behind counters are now stale.
    if let Some(svc) = super::pr_service::service_handle(&state) {
        svc.trigger(&path);
    }
    if let Some(svc) = status_service_handle(&state) {
        svc.trigger(&path, RefreshCause::Mutation);
    }
    Ok(MergeOutcome {
        ok: true,
        auto_merge_enabled: auto,
        message,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn doppel_writes_only_to_its_own_group_branches() {
        let ok = |b: &str| super::group_branch(b).is_ok();
        assert!(ok("doppel/dependency-updates-1765900000"));
        for not in [
            "main",
            "doppel/dependency-updates-",
            "doppel/fix-cache-aa0001",
            "doppel/dependency-updates-1/x",
            "doppel/dependency-updates-a..b",
            "dependabot/cargo/serde-1.0.2",
        ] {
            assert!(!ok(not), "{not}");
        }
    }

    #[test]
    fn a_merge_into_the_group_is_told_from_what_github_answers() {
        let out = |ok: bool, stdout: &str, stderr: &str| super::gh::GhOut {
            ok,
            stdout: stdout.into(),
            stderr: stderr.into(),
        };
        assert_eq!(
            super::folded(&out(true, "abc\n", "")),
            Ok(super::Folded::Merged("abc".into()))
        );
        assert_eq!(
            super::folded(&out(true, "", "")),
            Ok(super::Folded::Nothing)
        );
        assert_eq!(
            super::folded(&out(false, "", "gh: Merge conflict (HTTP 409)")),
            Ok(super::Folded::Conflict)
        );
        assert!(super::folded(&out(false, "", "gh: Not Found (HTTP 404)")).is_err());
    }

    #[test]
    fn default_branch_commits_are_read_with_their_time() {
        let out = r#"[{"message":"Revert \"x\"","at":"2026-12-16T10:00:00Z"},
            {"message":"no time"},{"message":"y","at":"not a time"}]"#;
        assert_eq!(
            super::commits_of(out),
            vec![("Revert \"x\"".to_string(), 1_797_415_200_000)]
        );
        assert!(super::commits_of("not json").is_empty());
    }

    #[test]
    fn the_revert_github_opened_is_read_from_its_answer() {
        let answer = r#"{"data":{"revertPullRequest":{"revertPullRequest":
            {"number":60,"url":"https://github.com/a/b/pull/60","headRefOid":"abc"}}}}"#;
        assert_eq!(
            super::opened_revert(answer),
            Some(super::OpenedRevert {
                number: 60,
                url: "https://github.com/a/b/pull/60".into(),
                head_sha: "abc".into(),
            })
        );
        assert_eq!(
            super::opened_revert(r#"{"data":{"revertPullRequest":null}}"#),
            None
        );
    }

    fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                out.push((path.display().to_string(), text));
            }
        }
    }

    /// The README's GitHub rule: one comment, `@dependabot rebase`, asked
    /// only by the maintenance nudge; no other comment, review or label is
    /// written from raum.
    #[test]
    fn doppel_writes_one_comment_and_only_on_dependabot_updates() {
        let mut files = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let this = include_str!("merge.rs");
        let (code, _) = this.split_once("#[cfg(test)]\nmod tests {").unwrap();
        assert_eq!(code.matches("/comments\"").count(), 1);
        assert!(code.contains("let body = format!(\"body={DEPENDABOT_REBASE}\");"));
        assert_eq!(super::DEPENDABOT_REBASE, "@dependabot rebase");
        // REST endpoints, and `gh pr|issue comment|review|edit`.
        let writes = [
            "/comments",
            "/reviews",
            "/labels",
            "\"comment\",",
            "\"review\",",
            "\"pr\", \"edit\"",
            "\"issue\", \"edit\"",
        ];
        for (path, text) in &files {
            if path.ends_with("github/merge.rs") {
                continue;
            }
            for write in writes {
                assert!(
                    !text.contains(write),
                    "{path} writes to GitHub with {write}: only merge.rs may, for Dependabot"
                );
            }
        }
        let calls = |name: &str| -> Vec<&str> {
            files
                .iter()
                .filter(|(path, _)| !path.ends_with("github/merge.rs"))
                .filter(|(_, text)| text.contains(&format!("::{name}(")))
                .map(|(path, _)| path.as_str())
                .collect()
        };
        for name in ["ask_dependabot_rebase", "rerun_failed_jobs"] {
            let callers = calls(name);
            assert_eq!(callers.len(), 1, "{name} is called from {callers:?}");
            assert!(callers[0].ends_with("doppel/service.rs"));
        }
        let service = files
            .iter()
            .find(|(path, _)| path.ends_with("doppel/service.rs"))
            .map(|(_, text)| text.as_str())
            .unwrap();
        // A merge of doppel's own fix is asked only through the app's merge
        // transport, at exactly the selected pull request and head, and that
        // only from the one place that checks the developer's setup, the
        // fix's push record and that same target again right before it.
        let callers = calls("merge_own_fix");
        assert_eq!(callers.len(), 1, "merge_own_fix is called from {callers:?}");
        assert!(callers[0].ends_with("doppel/publish.rs"));
        let publish = files
            .iter()
            .find(|(path, _)| path.ends_with("doppel/publish.rs"))
            .map(|(_, text)| text.as_str())
            .unwrap();
        let transport = &publish[publish.find("impl MergeEnv for AppEnv {").unwrap()..];
        let transport = &transport[..transport.find("\n}\n").unwrap()];
        assert!(transport.contains("::merge_own_fix(root, number, url, head, allowed)"));
        let merge_callers: Vec<&str> = files
            .iter()
            .filter(|(path, _)| !path.ends_with("github/merge.rs"))
            .filter(|(_, text)| text.contains(".merge_fix("))
            .map(|(path, _)| path.as_str())
            .collect();
        assert_eq!(
            merge_callers.len(),
            1,
            "merge_fix is called from {merge_callers:?}"
        );
        assert!(merge_callers[0].ends_with("doppel/service.rs"));
        let merging = &service[service.find("async fn merge_own_fix_with(").unwrap()..];
        let merging = &merging[..merging.find("\n    }\n").unwrap()];
        assert!(merging.contains("self.may_merge_fix(&store, slug, root, &target)"));
        assert!(merging.contains("github.merge_fix(root, &target, allowed)"));
        assert_eq!(service.matches(".merge_fix(").count(), 1);
        // A revert is opened only on the developer's Undo, and only its
        // pull request is merged, only from the one place that checks the
        // ledger still waits on it.
        let revert = files
            .iter()
            .find(|(path, _)| path.ends_with("doppel/service/revert.rs"))
            .map(|(_, text)| text.as_str())
            .unwrap();
        let callers = calls("open_revert");
        assert_eq!(callers.len(), 1, "open_revert is called from {callers:?}");
        assert!(callers[0].ends_with("doppel/service/revert.rs"));
        let undoing = &revert[revert.find("pub async fn undo_merges").unwrap()..];
        let undoing = &undoing[..undoing.find("\n    }\n").unwrap()];
        assert!(undoing.contains("::open_revert("));
        let callers = calls("merge_revert");
        assert_eq!(callers.len(), 1, "merge_revert is called from {callers:?}");
        assert!(callers[0].ends_with("doppel/service/revert.rs"));
        let reverting = &revert[revert.find("async fn merge_reverts").unwrap()..];
        let reverting = &reverting[..reverting.find("\n    }\n").unwrap()];
        assert!(reverting.contains("revert_waits(&ledger, &m.url, &head)"));
        assert!(reverting.contains("::merge_revert("));
        // A group's branch, its merges and its pull request are written
        // only from the one place that reads the setup again right before.
        let updates = files
            .iter()
            .find(|(path, _)| path.ends_with("doppel/service/updates.rs"))
            .map(|(_, text)| text.as_str())
            .unwrap();
        for name in [
            "create_group_branch",
            "fold_into_group",
            "open_group_pr",
            "close_group",
            "delete_group_branch",
            "merge_group",
        ] {
            let callers = calls(name);
            assert_eq!(callers.len(), 1, "{name} is called from {callers:?}");
            assert!(callers[0].ends_with("doppel/service/updates.rs"));
        }
        assert!(updates.contains("self.groups_updates(&store, slug, root)"));
        for (path, text) in &files {
            if path.ends_with("github/merge.rs") {
                continue;
            }
            for write in ["/merges", "/git/refs"] {
                assert!(
                    !text.contains(write),
                    "{path} writes to GitHub with {write}"
                );
            }
        }
        let nudging = &service[service.find("async fn nudge_updates").unwrap()..];
        let nudging = &nudging[..nudging.find("\n    }\n").unwrap()];
        assert!(
            nudging.contains("is_ok_and(|store| self.handles_maintenance(&store, slug, root))")
        );
        assert!(nudging.contains("::ask_dependabot_rebase("));
        assert!(nudging.contains("::rerun_failed_jobs("));
    }
}
