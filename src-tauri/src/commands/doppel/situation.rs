//! The inventory pass (plan 30 §3.2): what code alone can see of where a
//! project stands. Releases, deployments and how many people outside the
//! project opened issues come from `gh`; the developer's own commits from
//! `git log`; when they last used an agent session from the transcripts'
//! file times. No model runs, nothing is journalled, and no title, body or
//! transcript text is read.
//!
//! Each source stands alone: one that cannot be read keeps its old values
//! and says why in `Inventory::blind`. "Nothing there" is never said about
//! something doppel could not see.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use raum_core::doppel::redact_text;
use raum_core::doppel::situation::{
    Inventory, OWN_COMMITS_FORMAT, ObservedDeployment, ObservedRelease, OutsideAuthors, OwnCommit,
    Situation, is_doppel_branch, parse_deployment_observation, parse_outside_authors,
    parse_own_commits, parse_releases,
};
use raum_core::doppel::understanding::recipe::{
    ReleaseObservation, parse_tag_release, parse_tag_runs,
};
use raum_core::review::transcript::newest_session_ms;
use raum_core::usage::time::format_rfc3339_ms;
use tracing::debug;

use super::watch::{gh_json, newest_per_environment};
use crate::commands::github::gh;

/// How often the inventory pass runs per project.
pub(super) const INVENTORY_EVERY_MS: u64 = 6 * 60 * 60 * 1000;
/// The developer's commits are read over this many days.
const OWN_COMMITS_DAYS: u32 = 14;
/// At most this many of them.
const OWN_COMMITS_MAX: u32 = 30;
/// People outside the project are counted over this window.
const AUTHORS_WINDOW_MS: u64 = 90 * 24 * 60 * 60 * 1000;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_REASON: usize = 160;

/// What one inventory pass read. `Err` holds why a source could not be
/// read, in words for the user.
#[derive(Debug, Clone)]
pub(super) struct InventoryReport {
    pub at_ms: u64,
    pub releases: Result<Vec<ObservedRelease>, String>,
    pub deployments: Result<Vec<ObservedDeployment>, String>,
    pub authors: Result<OutsideAuthors, String>,
    pub commits: Result<Vec<OwnCommit>, String>,
    pub newest_session_ms: Result<u64, String>,
}

/// Whether the project's inventory is due: never taken, older than
/// [`INVENTORY_EVERY_MS`], or taken by a clock that ran ahead.
pub(super) fn inventory_due(inventory: &Inventory, now_ms: u64) -> bool {
    inventory.at_ms == 0
        || inventory.at_ms > now_ms
        || now_ms - inventory.at_ms >= INVENTORY_EVERY_MS
}

/// Read every source once. `cwds` are the project's root and worktrees
/// whose transcripts count ([`session_cwds`]); `fix_branches` the
/// `DoppelItem::fix_branch` names, whose commits are doppel's. At most 7
/// `gh` calls and 2 `git` calls.
pub(super) async fn inventory(
    root: &Path,
    cwds: &[PathBuf],
    home: &Path,
    fix_branches: &[String],
    now_ms: u64,
) -> InventoryReport {
    let gh_status = gh::status().await;
    let github = if !gh_status.installed {
        Err("the gh CLI is not installed".to_string())
    } else if gh_status.hosts.is_empty() {
        Err("gh is not signed in".to_string())
    } else {
        Ok(())
    };
    let (releases, deployments, authors) = match github {
        Ok(()) => (
            releases(root).await,
            deployments(root).await,
            outside_authors(root, now_ms).await,
        ),
        Err(why) => (Err(why.clone()), Err(why.clone()), Err(why)),
    };
    let commits = own_commits(root, fix_branches, now_ms).await;
    let (owned_cwds, owned_home) = (cwds.to_vec(), home.to_path_buf());
    let sessions = tokio::task::spawn_blocking(move || newest_session_ms(&owned_cwds, &owned_home))
        .await
        .map_err(|e| e.to_string())
        .and_then(|read| read.map_err(|e| e.to_string()))
        .map_err(|e| reason(&format!("the agent sessions could not be listed: {e}")));
    let report = InventoryReport {
        at_ms: now_ms,
        releases,
        deployments,
        authors,
        commits,
        newest_session_ms: sessions,
    };
    debug!(root = %root.display(), ?report, "doppel: inventory taken");
    report
}

impl InventoryReport {
    /// Bring `situation` up to date: releases and deployments go through
    /// `observe_releases` / `observe_deployments`, the rest into the
    /// inventory. A source that could not be read keeps its old values and
    /// its reason goes into `blind`; one that was read clears its reason.
    /// Returns whether anything changed.
    pub(super) fn apply(self, situation: &mut Situation) -> bool {
        let before = situation.clone();
        let now = self.at_ms;
        situation.inventory.at_ms = now;
        match self.releases {
            Ok(releases) => {
                situation.observe_releases(&releases, now);
                situation.inventory.releases_read_ms = now;
                situation.inventory.blind.remove("releases");
            }
            Err(why) => blind(&mut situation.inventory, "releases", why),
        }
        match self.deployments {
            Ok(deployments) => {
                situation.observe_deployments(&deployments, now);
                situation.inventory.deployments_read_ms = now;
                situation.inventory.blind.remove("deployments");
            }
            Err(why) => blind(&mut situation.inventory, "deployments", why),
        }
        let inventory = &mut situation.inventory;
        match self.authors {
            Ok(authors) => {
                inventory.outside = Some(authors);
                inventory.authors_read_ms = now;
                inventory.blind.remove("authors");
            }
            Err(why) => blind(inventory, "authors", why),
        }
        match self.commits {
            Ok(commits) => {
                let newest = commits.iter().map(|c| c.at_ms.min(now)).max();
                inventory.newest_commit_ms = inventory.newest_commit_ms.max(newest.unwrap_or(0));
                inventory.git_read_ms = now;
                inventory.blind.remove("git");
            }
            Err(why) => blind(inventory, "git", why),
        }
        match self.newest_session_ms {
            Ok(newest) => {
                inventory.newest_session_ms = inventory.newest_session_ms.max(newest.min(now));
                inventory.sessions_read_ms = now;
                inventory.blind.remove("sessions");
            }
            Err(why) => blind(inventory, "sessions", why),
        }
        *situation != before
    }
}

fn blind(inventory: &mut Inventory, source: &str, why: String) {
    inventory.blind.insert(source.to_string(), why);
}

/// The project's root and its worktrees from `git worktree list
/// --porcelain`, minus worktrees on doppel's branches: a session there is
/// doppel's fix, not the developer working.
pub(super) fn session_cwds(root: &Path, porcelain: &str) -> Vec<PathBuf> {
    let mut cwds = vec![root.to_path_buf()];
    let mut path: Option<PathBuf> = None;
    let mut doppels = false;
    // A blank line ends each worktree's block; the last may lack one.
    for line in porcelain.lines().chain(std::iter::once("")) {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(p));
            doppels = false;
        } else if let Some(branch) = line.strip_prefix("branch ") {
            doppels = is_doppel_branch(branch);
        } else if line.is_empty() {
            if let Some(p) = path.take()
                && !doppels
                && p != root
            {
                cwds.push(p);
            }
            doppels = false;
        }
    }
    cwds
}

/// [`session_cwds`] of the repository at `root`; only the root when git
/// cannot list its worktrees.
pub(super) async fn project_session_cwds(root: &Path) -> Vec<PathBuf> {
    let porcelain = git(root, &["worktree", "list", "--porcelain"])
        .await
        .unwrap_or_default();
    session_cwds(root, &porcelain)
}

/// The developer's own commits of the last 14 days, newest first: authored
/// with the repository's `user.email`, on any local or remote branch except
/// doppel's (`doppel/…`, `…/doppel/…` and every recorded fix branch), no
/// merges; a subject carrying a card's claim marker and a bot author are
/// left out (`parse_own_commits`).
pub(super) async fn own_commits(
    root: &Path,
    fix_branches: &[String],
    now_ms: u64,
) -> Result<Vec<OwnCommit>, String> {
    let email = git(root, &["config", "user.email"]).await?;
    let email = email.trim();
    if email.is_empty() {
        return Err(
            "no git user.email is set here, so your own commits cannot be told apart".to_string(),
        );
    }
    let args = own_commits_args(email, fix_branches);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let log = git(root, &args).await?;
    Ok(parse_own_commits(&log, now_ms))
}

/// The `git log` arguments of [`own_commits`]. `--exclude` applies to the
/// next `--branches` / `--remotes` only, so each gets the full list.
fn own_commits_args(email: &str, fix_branches: &[String]) -> Vec<String> {
    let mut local = vec!["doppel/*".to_string(), "*/doppel/*".to_string()];
    local.extend(fix_branches.iter().cloned());
    let mut remote = vec!["*/doppel/*".to_string()];
    remote.extend(fix_branches.iter().map(|b| format!("*/{b}")));
    let mut args = vec!["log".to_string()];
    args.extend(local.iter().map(|p| format!("--exclude={p}")));
    args.push("--branches".into());
    args.extend(remote.iter().map(|p| format!("--exclude={p}")));
    args.extend([
        "--remotes".to_string(),
        "--no-merges".to_string(),
        format!("--since={OWN_COMMITS_DAYS}.days"),
        "--fixed-strings".to_string(),
        format!("--author={email}"),
        "-n".to_string(),
        OWN_COMMITS_MAX.to_string(),
        format!("--format={OWN_COMMITS_FORMAT}"),
    ]);
    args
}

async fn releases(root: &Path) -> Result<Vec<ObservedRelease>, String> {
    let out = gh::run(
        root,
        &[
            "release",
            "list",
            "--limit",
            "5",
            "--json",
            "tagName,publishedAt,isDraft,isPrerelease",
        ],
    )
    .await;
    Ok(parse_releases(&gh_json(out)?))
}

/// The `gh` calls that read one tag's release for the release recipes
/// (plan 25 §3.18): the release with its assets, and the workflow runs on
/// the tag. Both go through [`gh::run`], the shared `gh` process limit.
pub(super) fn tag_reads(tag: &str) -> [Vec<String>; 2] {
    let args = |a: &[&str]| a.iter().map(ToString::to_string).collect::<Vec<_>>();
    [
        args(&[
            "release",
            "view",
            tag,
            "--json",
            "tagName,publishedAt,isDraft,isPrerelease,assets",
        ]),
        args(&[
            "run",
            "list",
            "--branch",
            tag,
            "--limit",
            "20",
            "--json",
            "workflowName,status,conclusion,headSha,number,createdAt,updatedAt",
        ]),
    ]
}

/// One tag's release and the workflow runs on it, read only when the
/// release recipes want it (`recipe::tag_to_read`). `Err` says why.
pub(super) async fn release_of_tag(root: &Path, tag: &str) -> Result<ReleaseObservation, String> {
    let [view, runs] = tag_reads(tag);
    let view: Vec<&str> = view.iter().map(String::as_str).collect();
    let runs: Vec<&str> = runs.iter().map(String::as_str).collect();
    let release = gh_json(gh::run(root, &view).await)?;
    let runs = gh_json(gh::run(root, &runs).await)?;
    Ok(ReleaseObservation {
        tag: tag.to_string(),
        release: parse_tag_release(&release),
        runs: parse_tag_runs(&runs),
    })
}

/// The newest status of each environment's newest deployment, as the
/// deployments watch reads them. Read only when every call answered.
async fn deployments(root: &Path) -> Result<Vec<ObservedDeployment>, String> {
    let list = gh::run(
        root,
        &["api", "repos/{owner}/{repo}/deployments?per_page=15"],
    )
    .await;
    let list = gh_json(list)?;
    let mut seen = Vec::new();
    for (environment, id) in newest_per_environment(&list) {
        let path = format!("repos/{{owner}}/{{repo}}/deployments/{id}/statuses?per_page=1");
        let statuses = gh_json(gh::run(root, &["api", &path]).await)?;
        seen.extend(parse_deployment_observation(&environment, &statuses));
    }
    Ok(seen)
}

async fn outside_authors(root: &Path, now_ms: u64) -> Result<OutsideAuthors, String> {
    let since = now_ms.saturating_sub(AUTHORS_WINDOW_MS);
    let since = format_rfc3339_ms(i64::try_from(since).unwrap_or(i64::MAX));
    let path = format!("repos/{{owner}}/{{repo}}/issues?state=all&since={since}&per_page=50");
    let json = gh_json(gh::run(root, &["api", &path]).await)?;
    Ok(parse_outside_authors(&json, now_ms))
}

/// `git` in `root`, bounded in time. `Err` says why, in words.
async fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match tokio::time::timeout(GIT_TIMEOUT, cmd.output()).await {
        Err(_) => Err("git did not answer in time".to_string()),
        Ok(Err(e)) => Err(reason(&format!("git could not run: {e}"))),
        Ok(Ok(out)) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into()),
        Ok(Ok(out)) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let said = stderr
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("git failed");
            Err(reason(said))
        }
    }
}

/// Redacted, one line, clipped: a reason shown to the user.
fn reason(text: &str) -> String {
    let text = redact_text(text);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= MAX_REASON {
        return text;
    }
    let mut clipped: String = text.chars().take(MAX_REASON).collect();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests;
