//! A line the developer allowed, added to the project's instruction file
//! (plan 70 §3.1, L4b): its own worktree on `doppel/convention-{id}` from
//! the default branch, one commit that adds exactly that line, then raum's
//! publisher (review, push, pull request) like a fix. Code only; no model.

use std::path::Path;

use raum_core::doppel::instructions::insert_line;
use raum_core::doppel::publish::{self as rules, git_dir_snapshot, strip_userinfo};
use raum_core::doppel::{Convention, ConventionState, ThreadRole};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tracing::{info, warn};

use super::DoppelService;
use super::publish::PublishKind;
use super::service::now_ms;
use crate::commands::github::review_gate::{default_branch, git_common_dir};
use crate::commands::worktree::{WorktreeCreateOptions, worktree_create};

/// The branch a line is committed on.
#[must_use]
pub(crate) fn branch_for(id: &str) -> String {
    format!("doppel/convention-{id}")
}

/// The days the developer said it, once each, as the question names them.
pub(super) fn days(c: &Convention, now: u64, offset_min: i32) -> Vec<String> {
    use raum_core::usage::time::short_day_label;
    let mut days: Vec<String> = Vec::new();
    for at in &c.evidence_at_ms {
        let day = short_day_label(
            i64::try_from(*at).unwrap_or(i64::MAX),
            i64::try_from(now).unwrap_or(i64::MAX),
            offset_min,
        );
        if !days.contains(&day) {
            days.push(day);
        }
    }
    days
}

/// The pull request body: the line, then the developer's own words with
/// their day (what is no longer kept says so).
pub(super) fn pr_body(svc: &DoppelService, slug: &str, c: &Convention) -> String {
    use raum_core::usage::time::short_day_label;
    let now = now_ms();
    let offset = super::watch::local_utc_offset() / 60;
    let quotes: Vec<(String, String)> =
        super::learning::cited_views(svc.store(), slug, &c.evidence)
            .into_iter()
            .zip(c.evidence_at_ms.iter().copied().chain(std::iter::repeat(0)))
            .map(|(cited, at)| {
                let at = if cited.at_ms > 0 { cited.at_ms } else { at };
                let day = short_day_label(
                    i64::try_from(at).unwrap_or(i64::MAX),
                    i64::try_from(now).unwrap_or(i64::MAX),
                    offset,
                );
                (day, cited.text)
            })
            .collect();
    rules::convention_pr_body(&c.line, &quotes)
}

/// Add `c.line` to `c.target` in the worktree at `worktree` and commit that
/// file alone, without hooks. The commit's sha. `Err`: why not (the file is
/// a link, it already says it, git failed).
pub(crate) fn commit_line(
    worktree: &Path,
    c: &Convention,
    days: &[String],
) -> Result<String, String> {
    let path = worktree.join(&c.target);
    let existing = match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_file() => {
            std::fs::read_to_string(&path).map_err(|_| format!("{} could not be read", c.target))?
        }
        Ok(_) => return Err(format!("{} is not a plain file", c.target)),
        Err(_) => String::new(),
    };
    let Some(text) = insert_line(&existing, &c.line) else {
        return Err(format!("{} already says it", c.target));
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|_| format!("{} could not be written", c.target))?;
    }
    std::fs::write(&path, text).map_err(|_| format!("{} could not be written", c.target))?;
    let git = |args: &[&str]| -> Result<String, String> {
        let out = crate::git::git_cmd(&worktree.to_string_lossy())
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|_| "git could not be run".to_string())?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            let err = String::from_utf8_lossy(&out.stderr);
            let first = err.lines().map(str::trim).find(|l| !l.is_empty());
            Err(format!(
                "git said: {}",
                raum_core::doppel::redact_text(first.unwrap_or("no reason given"))
            ))
        }
    };
    git(&["add", "--", &c.target])?;
    let [subject, asked, trailer] =
        rules::convention_commit_message(&c.line, c.evidence.len(), days, &c.id);
    git(&[
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "--quiet",
        "--no-verify",
        "-m",
        &subject,
        "-m",
        &asked,
        "-m",
        &trailer,
        "--",
        &c.target,
    ])?;
    git(&["rev-parse", "HEAD"])
}

/// After the developer's Allow: make the line's worktree from the default
/// branch, commit the line, record where it goes and hand it to the
/// publisher. Anything that fails closes it as failed and says why once.
pub(super) async fn apply<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    id: &str,
) {
    let Some(c) = svc
        .ledger(slug)
        .conventions
        .into_iter()
        .find(|c| c.id == id && c.state == ConventionState::Accepted && c.branch.is_none())
    else {
        return;
    };
    match commit(app, svc, slug, &c).await {
        Ok(()) => {
            super::publish::publish_and_tell(app, svc, slug, PublishKind::Convention(c.id.clone()))
                .await;
        }
        Err(why) => {
            warn!(project = slug, convention = %c.id, why, "doppel: line not added");
            svc.mutate(slug, |ledger, _| {
                ledger
                    .conventions
                    .iter_mut()
                    .find(|x| x.id == c.id)
                    .is_some_and(|x| {
                        x.state = ConventionState::Failed;
                        true
                    })
            });
            svc.post(
                slug,
                ThreadRole::Event,
                &format!(
                    "I could not add the line \"{}\" to {}: {why}.",
                    c.line, c.target
                ),
                None,
            );
        }
    }
    super::notify(app, slug);
}

/// The worktree, the commit and the record of where it goes.
async fn commit<R: Runtime>(
    app: &AppHandle<R>,
    svc: &DoppelService,
    slug: &str,
    c: &Convention,
) -> Result<(), String> {
    let root = {
        let state = app.state::<crate::state::AppHandleState>();
        let store = state
            .config_store
            .lock()
            .map_err(|_| "raum's settings are busy")?;
        store
            .read_project(slug)
            .ok()
            .flatten()
            .map(|p| p.root_path)
            .ok_or("the project is gone")?
    };
    let root_s = root.to_string_lossy().into_owned();
    let base = default_branch(&root_s);
    // From the default branch as the remote has it, else as it is here; a
    // commit, so the new branch tracks nothing.
    let from = start_point(&root_s, &base).ok_or("the default branch could not be found")?;
    let options = WorktreeCreateOptions {
        create_branch: true,
        from_ref: Some(from),
        base_branch: Some(base.clone()),
        skip_hydration: true,
        path_strategy: None,
        path_pattern_override: None,
    };
    let created = worktree_create(
        app.clone(),
        app.state(),
        slug.to_string(),
        branch_for(&c.id),
        Some(options),
        Channel::new(|_| Ok(())),
    )
    .await?;
    let _ = app.emit(
        "worktree-branches-changed",
        serde_json::json!({ "slug": slug }),
    );
    let offset = super::watch::local_utc_offset() / 60;
    let days = days(c, now_ms(), offset);
    let (path, convention) = (created.path.clone(), c.clone());
    let (sha, snapshot, url) = tauri::async_runtime::spawn_blocking(move || {
        let sha = commit_line(Path::new(&path), &convention, &days)?;
        let common = git_common_dir(&path).ok_or("git could not say where the worktree is")?;
        let url = crate::git::git_cmd(&path)
            .args(["remote", "get-url", "--push", "origin"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| strip_userinfo(String::from_utf8_lossy(&o.stdout).trim()))
            .unwrap_or_default();
        Ok::<_, String>((sha, git_dir_snapshot(Path::new(&common)), url))
    })
    .await
    .map_err(|_| "the commit could not be made".to_string())??;
    let branch = created.branch.clone();
    svc.mutate(slug, |ledger, _| {
        ledger
            .conventions
            .iter_mut()
            .find(|x| x.id == c.id)
            .is_some_and(|x| {
                x.branch = Some(branch.clone());
                x.sha = Some(sha.clone());
                x.worktree = Some(created.path.clone());
                x.git_snapshot.clone_from(&snapshot);
                x.destination = Some(rules::Destination {
                    url: url.clone(),
                    branch: branch.clone(),
                    base: base.clone(),
                });
                true
            })
    });
    info!(project = slug, convention = %c.id, sha, "doppel: line committed");
    Ok(())
}

/// Whether `line` is gone from `path` on the branch `base` (plan 70 L7):
/// `Some(true)` when the branch once had it (git's pickaxe finds a commit
/// that added or removed it) and no longer does, `Some(false)` while it is
/// there, `None` when this checkout cannot tell (no such branch, or a copy
/// of it from before the merge). The branch as the remote has it decides
/// first, then the local one. Reads only; never fetches.
pub(super) fn line_gone(root: &Path, base: &str, path: &str, line: &str) -> Option<bool> {
    let root_s = root.to_string_lossy();
    let git = |args: &[&str]| {
        crate::git::git_cmd(&root_s)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .ok()
    };
    for r in [
        format!("refs/remotes/origin/{base}"),
        format!("refs/heads/{base}"),
    ] {
        let verified = git(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ])
        .is_some_and(|o| o.status.success());
        if !verified {
            continue;
        }
        // A file the branch does not have says nothing.
        let text = git(&["show", &format!("{r}:{path}")])
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        if raum_core::doppel::instructions::already_written(&text, line) {
            return Some(false);
        }
        let seen = git(&["log", "--format=%H", &format!("-S{line}"), &r, "--", path])
            .filter(|o| o.status.success())
            .is_some_and(|o| !o.stdout.trim_ascii().is_empty());
        if seen {
            return Some(true);
        }
    }
    None
}

/// `origin/{base}`'s commit, else `{base}`'s.
fn start_point(root: &str, base: &str) -> Option<String> {
    [
        format!("refs/remotes/origin/{base}"),
        format!("refs/heads/{base}"),
    ]
    .iter()
    .find_map(|r| {
        let out = crate::git::git_cmd(root)
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{r}^{{commit}}"),
            ])
            .output()
            .ok()?;
        let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !sha.is_empty()).then_some(sha)
    })
}
