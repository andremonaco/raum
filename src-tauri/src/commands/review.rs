//! Cross-harness review feature commands.
//!
//! The frontend spawns the reviewer as a new pane next to the reviewed one,
//! with the harness and model the user picked. The backend's job is split in
//! two thin commands:
//!
//! 1. [`prepare_review`] — gathers the inputs (prompt log, git diff, branch,
//!    transcript path), renders the brief, and returns the spawn payload
//!    the frontend should hand back to the existing `terminal_spawn`.
//! 2. [`record_review_link`] — once the new reviewer session is live, the
//!    frontend calls this to register the link and fire the
//!    `review:linked` Tauri event.
//!
//! Splitting it this way avoids reinventing the spawn pipeline (bridge
//! attach, harness-runtime registration, monitor-task setup) on the backend
//! side; we reuse the existing flow.
//!
//! [`clear_review_link`] is called when one of the linked panes closes so the
//! frontend can drop the linked-state badge.

use std::path::{Path, PathBuf};

use raum_core::AgentKind;
use raum_core::review::{BriefInputs, discover_transcript_path, render_review_brief};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime, State};
use tracing::{debug, warn};

use crate::commands::agent::resolve_project_dir;
use crate::git::git_bare;
use crate::state::AppHandleState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSpawnPayload {
    /// Initial prompt to feed the new reviewer harness on launch. The
    /// frontend forwards this verbatim into `terminal_spawn`'s
    /// `initial_prompt` field.
    pub initial_prompt: String,
    /// Harness kind to spawn for the reviewer pane (echoes the request).
    pub reviewer_kind: AgentKind,
    /// Project + worktree the reviewer should run in. **Same as the
    /// reviewed pane's worktree** — the whole point of the feature is
    /// that the reviewer sees the same code.
    pub project_slug: String,
    pub worktree_id: Option<String>,
    /// Echoed back so the frontend can pair the response with the
    /// session it should associate as "reviewed".
    pub reviewed_session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareReviewArgs {
    /// The session whose work will be reviewed.
    pub reviewed_session_id: String,
    /// Harness the reviewer will run, as picked by the user. Not a shell.
    pub reviewer_kind: AgentKind,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordReviewLinkArgs {
    /// Session id of the freshly spawned reviewer harness.
    pub reviewer_session_id: String,
    /// Session id of the harness being reviewed.
    pub reviewed_session_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearReviewLinkArgs {
    pub session_id: String,
}

#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct ReviewLinkedPayload {
    reviewer_session_id: String,
    reviewed_session_id: String,
}

/// Gather inputs and render the review brief. Returns a spawn payload the
/// frontend hands to its existing `terminal_spawn` call.
///
/// Errors are returned as plain strings so the frontend can render them as
/// toasts without typed error juggling.
#[tauri::command]
pub async fn prepare_review<R: Runtime>(
    _app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    args: PrepareReviewArgs,
) -> Result<ReviewSpawnPayload, String> {
    let reviewer_kind = args.reviewer_kind;
    if reviewer_kind == AgentKind::Shell {
        return Err("A plain shell can't review another harness.".to_string());
    }

    // Snapshot identity + per-pane metadata under the registry lock, then
    // drop it before doing I/O. We never await while holding the lock.
    let (reviewed_kind, reviewed_project_slug, reviewed_worktree_id) = {
        let reg = state
            .terminals
            .lock()
            .map_err(|e| format!("terminals lock: {e}"))?;
        let reviewed = reg
            .item(&args.reviewed_session_id)
            .ok_or_else(|| "Reviewed pane no longer exists.".to_string())?;
        (
            reviewed.kind,
            reviewed.project_slug.clone(),
            reviewed.worktree_id.clone(),
        )
    };

    if reviewed_kind == AgentKind::Shell {
        return Err("A plain shell pane has no recorded prompts to review.".to_string());
    }
    let Some(project_slug) = reviewed_project_slug else {
        return Err("Reviewed pane has no associated project.".to_string());
    };

    // Resolve the worktree directory. This is where the reviewer will
    // also run, so it has access to the same code and git state.
    let cwd = resolve_project_dir(&state, Some(&project_slug), reviewed_worktree_id.as_deref());
    if cwd.as_os_str().is_empty() || !cwd.is_dir() {
        return Err("Reviewed pane's worktree directory is unavailable.".to_string());
    }

    // The brief no longer replays the colleague's prompts — it points the
    // reviewer at the session log on disk plus the files that changed, then
    // lets it dig into git itself. All we gather here is git state and the
    // transcript path. These are blocking subprocess / filesystem calls, so
    // run them off the async executor.
    let (branch, base, files_changed, commits_ahead, transcript_path) =
        tokio::task::spawn_blocking(move || {
            let home_dir = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
            let branch = detect_branch(&cwd).unwrap_or_else(|| "HEAD".to_string());
            let base = detect_base_branch(&cwd).unwrap_or_else(|| "main".to_string());
            // Files changed = committed since base ∪ dirty working tree,
            // deduped. We don't prescribe a diff range; the reviewer derives
            // the actual changes from git.
            let mut files = git_changed_files(&cwd, &base);
            files.extend(git_uncommitted_files(&cwd));
            files.sort();
            files.dedup();
            let commits_ahead = git_commits_ahead(&cwd, &base);
            let transcript_path = discover_transcript_path(reviewed_kind, &cwd, &home_dir);
            (branch, base, files, commits_ahead, transcript_path)
        })
        .await
        .map_err(|e| format!("git probe task failed: {e}"))?;

    let initial_prompt = render_review_brief(&BriefInputs {
        files_changed: &files_changed,
        branch: &branch,
        base: &base,
        commits_ahead,
        transcript_path: transcript_path.as_deref(),
        reviewed_harness: harness_display_name(reviewed_kind),
    });
    debug!(
        ?reviewer_kind,
        reviewed_session_id = %args.reviewed_session_id,
        files = files_changed.len(),
        brief_bytes = initial_prompt.len(),
        "prepared review brief",
    );

    Ok(ReviewSpawnPayload {
        initial_prompt,
        reviewer_kind,
        project_slug,
        worktree_id: reviewed_worktree_id,
        reviewed_session_id: args.reviewed_session_id,
    })
}

/// Record a fresh review link. Called by the frontend right after it has
/// successfully spawned the new reviewer pane. Emits `review:linked` so any
/// other UI surface that cares about linked state updates immediately.
#[tauri::command]
pub fn record_review_link<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    args: RecordReviewLinkArgs,
) -> Result<(), String> {
    {
        let mut links = state
            .review_links
            .lock()
            .map_err(|e| format!("review_links lock: {e}"))?;
        links.insert(
            args.reviewer_session_id.clone(),
            args.reviewed_session_id.clone(),
        );
    }
    let payload = ReviewLinkedPayload {
        reviewer_session_id: args.reviewer_session_id,
        reviewed_session_id: args.reviewed_session_id,
    };
    if let Err(e) = app.emit("review:linked", &payload) {
        warn!(error = %e, "review:linked emit failed");
    }
    Ok(())
}

/// Drop any review links touching `session_id` (whether as reviewer or as
/// reviewed). Called by the frontend on session-closed events so the badges
/// disappear when one side of the pair goes away.
#[tauri::command]
pub fn clear_review_link<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppHandleState>,
    args: ClearReviewLinkArgs,
) -> Result<(), String> {
    let removed: Vec<(String, String)> = {
        let mut links = state
            .review_links
            .lock()
            .map_err(|e| format!("review_links lock: {e}"))?;
        let mut victims: Vec<(String, String)> = Vec::new();
        // Drop the entry where this session is the reviewer.
        if let Some(reviewed) = links.remove(&args.session_id) {
            victims.push((args.session_id.clone(), reviewed));
        }
        // And any entry where it's the reviewed side.
        let other_keys: Vec<String> = links
            .iter()
            .filter_map(|(k, v)| {
                if v == &args.session_id {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        for k in other_keys {
            if let Some(reviewed) = links.remove(&k) {
                victims.push((k, reviewed));
            }
        }
        victims
    };
    for (reviewer, reviewed) in removed {
        let payload = ReviewLinkedPayload {
            reviewer_session_id: reviewer,
            reviewed_session_id: reviewed,
        };
        if let Err(e) = app.emit("review:unlinked", &payload) {
            warn!(error = %e, "review:unlinked emit failed");
        }
    }
    Ok(())
}

// ---- helpers ---------------------------------------------------------------

fn harness_display_name(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::ClaudeCode => "Claude Code",
        AgentKind::Codex => "Codex",
        AgentKind::OpenCode => "OpenCode",
        AgentKind::Shell => "shell",
    }
}

fn detect_branch(cwd: &Path) -> Option<String> {
    let out = git_bare()
        .current_dir(cwd)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Best-effort base-branch detection. Tries `origin/HEAD`, falls back to
/// `main`, then `master`. None of these are guaranteed to exist; the brief
/// renderer still produces something useful with `commits_ahead = 0` and
/// an empty file list when this is wrong.
fn detect_base_branch(cwd: &Path) -> Option<String> {
    if let Ok(out) = git_bare()
        .current_dir(cwd)
        .args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if let Some(stripped) = s.strip_prefix("origin/") {
            return Some(stripped.to_string());
        }
        if !s.is_empty() {
            return Some(s);
        }
    }
    for candidate in ["main", "master"] {
        if git_bare()
            .current_dir(cwd)
            .args(["rev-parse", "--verify", candidate])
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Some(candidate.to_string());
        }
    }
    None
}

fn git_changed_files(cwd: &Path, base: &str) -> Vec<String> {
    let triple_dot = format!("{base}...HEAD");
    let out = match git_bare()
        .current_dir(cwd)
        .args(["diff", "--name-only", &triple_dot])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return Vec::new(),
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Collect files dirty in the working tree relative to HEAD — staged,
/// unstaged, and untracked. Parses `git status --porcelain -z` so file
/// names with spaces or special characters round-trip safely. Best-effort:
/// any failure returns an empty list, matching the rest of the git
/// helpers.
///
/// Renames are split into both sides (`R old -> new`) so the reviewer
/// sees both paths.
fn git_uncommitted_files(cwd: &Path) -> Vec<String> {
    let out = match git_bare()
        .current_dir(cwd)
        .args(["status", "--porcelain=v1", "-z", "--untracked-files=all"])
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return Vec::new(),
    };

    // `-z` separator: each entry is `XY <path>\0`; for renames/copies the
    // original path follows in a second `\0`-terminated field.
    let mut files: Vec<String> = Vec::new();
    let mut iter = out.stdout.split(|&b| b == 0);
    while let Some(raw) = iter.next() {
        if raw.is_empty() {
            continue;
        }
        // First 3 bytes are "XY ". Defensive against shorter rows.
        if raw.len() < 4 {
            continue;
        }
        let status = &raw[..2];
        let path = String::from_utf8_lossy(&raw[3..]).into_owned();
        files.push(path);
        // Renames/copies have an extra path entry to consume (the old name).
        if status[0] == b'R' || status[0] == b'C' {
            if let Some(old) = iter.next() {
                let old_path = String::from_utf8_lossy(old).into_owned();
                if !old_path.is_empty() {
                    files.push(old_path);
                }
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

fn git_commits_ahead(cwd: &Path, base: &str) -> usize {
    let range = format!("{base}..HEAD");
    let Ok(out) = git_bare()
        .current_dir(cwd)
        .args(["rev-list", "--count", &range])
        .output()
    else {
        return 0;
    };
    if !out.status.success() {
        return 0;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<usize>()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command as StdCommand;
    use tempfile::tempdir;

    fn init_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let s = StdCommand::new("git")
                .current_dir(dir)
                .args(args)
                .output()
                .expect("git");
            assert!(
                s.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&s.stderr)
            );
        };
        run(&["init", "--initial-branch=main"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        fs::write(dir.join("README.md"), "hi").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);
    }

    #[test]
    fn detect_branch_returns_main_on_fresh_repo() {
        let dir = tempdir().unwrap();
        init_repo(dir.path());
        assert_eq!(detect_branch(dir.path()).as_deref(), Some("main"));
    }

    #[test]
    fn detect_base_branch_falls_back_to_main_without_remote() {
        let dir = tempdir().unwrap();
        init_repo(dir.path());
        // No origin remote; fallback path should pick `main`.
        assert_eq!(detect_base_branch(dir.path()).as_deref(), Some("main"));
    }

    #[test]
    fn git_changed_files_lists_diff_against_base() {
        let dir = tempdir().unwrap();
        init_repo(dir.path());
        let run = |args: &[&str]| {
            StdCommand::new("git")
                .current_dir(dir.path())
                .args(args)
                .output()
                .expect("git");
        };
        run(&["checkout", "-b", "feat/x"]);
        fs::write(dir.path().join("new.rs"), "fn main() {}").unwrap();
        run(&["add", "new.rs"]);
        run(&["commit", "-m", "add new"]);
        let files = git_changed_files(dir.path(), "main");
        assert_eq!(files, vec!["new.rs".to_string()]);
        assert_eq!(git_commits_ahead(dir.path(), "main"), 1);
    }

    #[test]
    fn git_helpers_are_safe_outside_a_repo() {
        let dir = tempdir().unwrap();
        // No git init — every helper should degrade gracefully.
        assert!(detect_branch(dir.path()).is_none());
        assert!(detect_base_branch(dir.path()).is_none());
        assert!(git_changed_files(dir.path(), "main").is_empty());
        assert!(git_uncommitted_files(dir.path()).is_empty());
        assert_eq!(git_commits_ahead(dir.path(), "main"), 0);
    }

    #[test]
    fn git_uncommitted_files_picks_up_staged_unstaged_and_untracked() {
        let dir = tempdir().unwrap();
        init_repo(dir.path());
        let run = |args: &[&str]| {
            StdCommand::new("git")
                .current_dir(dir.path())
                .args(args)
                .output()
                .expect("git");
        };
        // Untracked file.
        fs::write(dir.path().join("untracked.rs"), "// new").unwrap();
        // Staged new file.
        fs::write(dir.path().join("staged.rs"), "// staged").unwrap();
        run(&["add", "staged.rs"]);
        // Unstaged modification of an existing tracked file.
        fs::write(dir.path().join("README.md"), "hi modified").unwrap();

        let dirty = git_uncommitted_files(dir.path());
        assert!(
            dirty.iter().any(|p| p == "untracked.rs"),
            "expected untracked.rs in {dirty:?}",
        );
        assert!(
            dirty.iter().any(|p| p == "staged.rs"),
            "expected staged.rs in {dirty:?}",
        );
        assert!(
            dirty.iter().any(|p| p == "README.md"),
            "expected README.md in {dirty:?}",
        );
    }

    #[test]
    fn git_uncommitted_files_empty_on_clean_repo() {
        let dir = tempdir().unwrap();
        init_repo(dir.path());
        assert!(git_uncommitted_files(dir.path()).is_empty());
    }

    #[test]
    fn prepare_review_args_take_the_reviewer_kind() {
        let args: PrepareReviewArgs = serde_json::from_value(serde_json::json!({
            "reviewedSessionId": "raum-a",
            "reviewerKind": "claude-code",
        }))
        .expect("args");
        assert_eq!(args.reviewed_session_id, "raum-a");
        assert_eq!(args.reviewer_kind, AgentKind::ClaudeCode);
    }

    #[test]
    fn harness_display_names_cover_all_kinds() {
        assert_eq!(harness_display_name(AgentKind::ClaudeCode), "Claude Code");
        assert_eq!(harness_display_name(AgentKind::Codex), "Codex");
        assert_eq!(harness_display_name(AgentKind::OpenCode), "OpenCode");
        assert_eq!(harness_display_name(AgentKind::Shell), "shell");
    }
}
