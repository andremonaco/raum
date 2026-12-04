//! What the fix duties read: the default branch and its runs, the newest
//! deployment per environment with its commit and ref, and a merged pull
//! request's merge commit when the pull request list did not give it. Only
//! `gh`, inside the shared limit; read by code only, never put into a
//! prompt.

use std::path::Path;

use raum_core::doppel::duty::engine::{Deployed, Look, Reads, Seen};
use serde_json::Value;

use super::super::watch::{gh_json, newest_per_environment};
use crate::commands::github::gh;

/// Read what the fix duties stepped this beat asked for into `seen`.
pub(super) async fn gather(root: &Path, reads: &Reads, seen: &mut Seen) {
    if reads.default_branch {
        seen.default_branch = default_branch(root).await;
        if let Some(branch) = seen.default_branch.clone()
            && !matches!(seen.ci.get(&branch), Some(Look::Seen(_)))
        {
            let runs = super::ci::runs(root, &branch).await;
            seen.ci.insert(branch, runs);
        }
    }
    if reads.deployments {
        seen.deployments = deployments(root).await;
    }
    for &number in &reads.merge_commits {
        if let Some(sha) = merge_commit(root, number).await {
            seen.merge_commits.insert(number, sha);
        }
    }
}

/// The repository's default branch on GitHub, as the CI watch asks it.
async fn default_branch(root: &Path) -> Option<String> {
    let out = gh::run(
        root,
        &[
            "repo",
            "view",
            "--json",
            "defaultBranchRef",
            "-q",
            ".defaultBranchRef.name",
        ],
    )
    .await
    .ok()?;
    let branch = out.stdout.trim();
    (out.ok && !branch.is_empty()).then(|| branch.to_string())
}

/// The newest deployment per environment, as the deployments watch reads
/// them (newest first, one status call each), with the commit and ref it
/// deployed. Blind when any call did not answer: a missing status must not
/// read as "not deployed".
pub(super) async fn deployments(root: &Path) -> Look<Vec<Deployed>> {
    let list = gh::run(
        root,
        &["api", "repos/{owner}/{repo}/deployments?per_page=15"],
    )
    .await;
    let list = match gh_json(list) {
        Ok(list) => list,
        Err(why) => return Look::Blind(why),
    };
    let mut out = Vec::new();
    for (environment, id) in newest_per_environment(&list) {
        let path = format!("repos/{{owner}}/{{repo}}/deployments/{id}/statuses?per_page=1");
        match gh_json(gh::run(root, &["api", &path]).await) {
            Ok(statuses) => out.push(deployed(&list, &environment, id, &statuses)),
            Err(why) => return Look::Blind(why),
        }
    }
    Look::Seen(out)
}

/// One environment's newest deployment `id` from the `list`, with the
/// newest of its `statuses`: `pending` while it has none.
pub(super) fn deployed(list: &Value, environment: &str, id: u64, statuses: &Value) -> Deployed {
    let text = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let deployment = list
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d.get("id").and_then(Value::as_u64) == Some(id));
    let status = statuses.as_array().and_then(|s| s.first());
    let state = status.map(|s| text(s, "state").to_ascii_lowercase());
    let url = status
        .map(|s| {
            ["log_url", "target_url", "environment_url"]
                .iter()
                .map(|key| text(s, key))
                .find(|u| !u.is_empty())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    Deployed {
        environment: environment.to_string(),
        sha: deployment.map(|d| text(d, "sha")).unwrap_or_default(),
        ref_name: deployment.map(|d| text(d, "ref")).unwrap_or_default(),
        state: state
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "pending".to_string()),
        url,
    }
}

/// The commit that merged pull request `number`: `Some(None)` when GitHub
/// answered without one, `None` when it did not answer.
async fn merge_commit(root: &Path, number: u64) -> Option<Option<String>> {
    let n = number.to_string();
    let json = gh_json(gh::run(root, &["pr", "view", &n, "--json", "mergeCommit"]).await).ok()?;
    Some(merge_commit_of(&json))
}

pub(super) fn merge_commit_of(json: &Value) -> Option<String> {
    json.get("mergeCommit")
        .and_then(|m| m.get("oid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
