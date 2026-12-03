//! Follow a harness into the worktree it moved to.
//!
//! A pane is bound to one worktree of its project (`worktree_id`, a worktree
//! path). An agent started in the project root often creates a worktree for
//! the feature and carries on there; without this module the pane would stay
//! filed under the root while the work happens elsewhere.
//!
//! Two signals rebind a harness session, both harness-agnostic:
//!
//! * **Working directory** — every hook payload a harness pipes to raum
//!   carries the session's `cwd`. When that directory crosses from one
//!   worktree of the project into another (Claude Code's `EnterWorktree`, a
//!   persistent `cd`), the pane follows. Edge-triggered on the *observed*
//!   worktree, never on a mismatch with the binding, so a pane moved by the
//!   explicit signal below is not dragged back by the next hook from an agent
//!   whose own cwd never left the root.
//! * **`raum worktree create`** — the CLI, run from inside a pane, reports the
//!   worktree it created ([`raum_hooks::WORKTREE_CREATED_EVENT`]). The
//!   agent's cwd may never change (harnesses commonly reset a `cd` out of
//!   the project directory), so this cannot be inferred from the first signal.
//!
//! A relocation updates the in-memory registry and `state/sessions.toml`
//! (so the pane is restored under the new worktree), then emits
//! `terminal-session-upserted` plus `terminal-session-relocated`; the
//! frontend moves the pane in the layout.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use raum_core::AgentKind;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tracing::{info, warn};

use super::entry::emit_terminal_session_upserted;
use crate::state::AppHandleState;

pub(super) const TERMINAL_SESSION_RELOCATED_EVENT: &str = "terminal-session-relocated";

/// Upper bound on the git lookups behind one relocation decision. They run on
/// the hook drain loop's task, which also carries permission requests.
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);

/// The last working directory a session reported, and the worktree of its
/// project that directory belongs to (`None`: outside the project).
#[derive(Debug, Clone)]
struct ObservedCwd {
    cwd: String,
    worktree: Option<String>,
    /// False when the lookup did not finish (git timed out): which worktree
    /// `cwd` lies in is unknown, so leaving it is no crossing to follow — read as
    /// "outside the project", the next hook from the root would drag a pane
    /// moved by `raum worktree create` back there.
    resolved: bool,
}

/// The worktree a session crossed into, if any: `resolved` is where its new
/// cwd lies (`None`: unknown, or outside the project), `previous` what it
/// last reported. The first sighting only sets the baseline, and a crossing
/// needs both ends known.
fn crossed_worktree(previous: Option<&ObservedCwd>, resolved: Option<String>) -> Option<String> {
    let previous = previous.filter(|p| p.resolved)?;
    let target = resolved?;
    (previous.worktree.as_deref() != Some(target.as_str())).then_some(target)
}

/// Per-session memory of the last hook-reported cwd. Keeps the common case —
/// thousands of hooks from one unchanged directory — to a map lookup, and
/// supplies the "previous worktree" the edge trigger compares against.
#[derive(Debug, Default)]
pub struct SessionCwdTracker {
    seen: Mutex<HashMap<String, ObservedCwd>>,
}

impl SessionCwdTracker {
    /// `Err(())` when `cwd` is what the session last reported (nothing to
    /// do); otherwise the previous observation, if any.
    fn changed(&self, session_id: &str, cwd: &str) -> Result<Option<ObservedCwd>, ()> {
        let seen = self.seen.lock().map_err(|_| ())?;
        match seen.get(session_id) {
            Some(prev) if prev.cwd == cwd => Err(()),
            prev => Ok(prev.cloned()),
        }
    }

    fn record(&self, session_id: &str, observed: ObservedCwd) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.insert(session_id.to_string(), observed);
        }
    }

    /// Drop what is remembered about `session_id` (it has no binding any
    /// more, or it ended).
    pub(crate) fn forget(&self, session_id: &str) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.remove(session_id);
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionRelocatedPayload {
    session_id: String,
    project_slug: String,
    worktree_id: String,
    previous_worktree_id: Option<String>,
}

/// What raum knows about a session that could be relocated.
struct Binding {
    project_slug: String,
    project_root: PathBuf,
    worktree_id: Option<String>,
}

/// Look the session up. `None` for unknown sessions, shells (a shell's cwd
/// is the user's business) and sessions without a registered project.
fn binding(state: &AppHandleState, session_id: &str) -> Option<Binding> {
    let item = state.terminals.lock().ok()?.item(session_id)?;
    if matches!(item.kind, AgentKind::Shell) {
        return None;
    }
    let project_slug = item.project_slug?;
    let project = state
        .config_store
        .lock()
        .ok()?
        .read_project(&project_slug)
        .ok()??;
    Some(Binding {
        project_slug,
        project_root: project.root_path,
        worktree_id: item.worktree_id,
    })
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Map a working-tree root onto the id raum uses for that worktree: the
/// project's configured root path for the main worktree, else the path
/// `git worktree list` reports — the same strings the sidebar scopes by.
/// `None` when the tree is not one of the project's worktrees (another
/// repository, a submodule).
fn worktree_id_for(project_root: &Path, listed: &[PathBuf], toplevel: &Path) -> Option<String> {
    let toplevel = canonical(toplevel);
    if toplevel == canonical(project_root) {
        return Some(project_root.to_string_lossy().into_owned());
    }
    listed
        .iter()
        .find(|path| canonical(path) == toplevel)
        .map(|path| path.to_string_lossy().into_owned())
}

/// Blocking: which worktree of the project at `project_root` contains `dir`?
fn resolve_worktree(project_root: &Path, dir: &Path) -> Option<String> {
    let out = crate::git::git_cmd(&dir.to_string_lossy())
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let toplevel = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if toplevel.as_os_str().is_empty() {
        return None;
    }
    if let Some(id) = worktree_id_for(project_root, &[], &toplevel) {
        return Some(id);
    }
    let listed: Vec<PathBuf> = raum_hydration::worktree_list(project_root)
        .ok()?
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    worktree_id_for(project_root, &listed, &toplevel)
}

/// [`resolve_worktree`] off the async threads, bounded by
/// [`RESOLVE_TIMEOUT`]. `None` when the lookup did not finish (unknown);
/// `Some(None)` when `dir` is outside the project.
async fn resolve_worktree_async(project_root: PathBuf, dir: PathBuf) -> Option<Option<String>> {
    let lookup = tokio::task::spawn_blocking(move || resolve_worktree(&project_root, &dir));
    match tokio::time::timeout(RESOLVE_TIMEOUT, lookup).await {
        Ok(Ok(resolved)) => Some(resolved),
        Ok(Err(e)) => {
            warn!(error = %e, "relocate: worktree lookup task failed");
            None
        }
        Err(_) => {
            warn!("relocate: worktree lookup timed out");
            None
        }
    }
}

/// A hook from `session_id` reported `cwd`. Rebind the pane when that
/// directory has crossed into a different worktree of the session's project.
pub(crate) async fn observe_hook_cwd<R: Runtime>(app: &AppHandle<R>, session_id: &str, cwd: &str) {
    let (previous, bound) = {
        let state: tauri::State<'_, AppHandleState> = app.state();
        let Ok(previous) = state.session_cwds.changed(session_id, cwd) else {
            return;
        };
        let Some(bound) = binding(&state, session_id) else {
            state.session_cwds.forget(session_id);
            return;
        };
        (previous, bound)
    };

    let resolved = resolve_worktree_async(bound.project_root.clone(), PathBuf::from(cwd)).await;

    let state: tauri::State<'_, AppHandleState> = app.state();
    state.session_cwds.record(
        session_id,
        ObservedCwd {
            cwd: cwd.to_string(),
            worktree: resolved.clone().flatten(),
            resolved: resolved.is_some(),
        },
    );
    // The first sighting only establishes the baseline: after an app restart
    // a pane moved by `raum worktree create` still reports the root as cwd.
    let Some(target) = crossed_worktree(previous.as_ref(), resolved.flatten()) else {
        return;
    };
    relocate(app, &state, session_id, &bound, &target, "cwd");
}

/// `raum worktree create`, run inside the pane of `session_id`, created the
/// worktree at `path`. Move the pane there.
pub(crate) async fn on_worktree_created<R: Runtime>(
    app: &AppHandle<R>,
    session_id: &str,
    path: &str,
) {
    let bound = {
        let state: tauri::State<'_, AppHandleState> = app.state();
        binding(&state, session_id)
    };
    let Some(bound) = bound else {
        return;
    };
    let Some(Some(target)) =
        resolve_worktree_async(bound.project_root.clone(), PathBuf::from(path)).await
    else {
        warn!(
            session_id,
            path, "relocate: created worktree is not part of the pane's project"
        );
        return;
    };
    let state: tauri::State<'_, AppHandleState> = app.state();
    relocate(app, &state, session_id, &bound, &target, "worktree-create");
}

fn relocate<R: Runtime>(
    app: &AppHandle<R>,
    state: &AppHandleState,
    session_id: &str,
    bound: &Binding,
    worktree_id: &str,
    reason: &str,
) {
    let updated = state
        .terminals
        .lock()
        .ok()
        .and_then(|mut registry| registry.set_worktree(session_id, worktree_id));
    let Some(item) = updated else {
        return;
    };
    match state.config_store.lock() {
        Ok(store) => {
            if let Err(e) = store.set_session_worktree(session_id, worktree_id) {
                warn!(error = %e, session_id, "relocate: persisting the worktree binding failed");
            }
        }
        Err(_) => warn!(session_id, "relocate: config_store lock poisoned"),
    }
    info!(
        session_id,
        from = ?bound.worktree_id,
        to = worktree_id,
        reason,
        "terminal session relocated to another worktree",
    );
    let payload = SessionRelocatedPayload {
        session_id: session_id.to_string(),
        project_slug: bound.project_slug.clone(),
        worktree_id: worktree_id.to_string(),
        previous_worktree_id: bound.worktree_id.clone(),
    };
    // Not for a session being closed: its removal must stay the last word.
    state.session_lifecycle.unless_closing(session_id, || {
        emit_terminal_session_upserted(app, &item);
        if let Err(e) = app.emit(TERMINAL_SESSION_RELOCATED_EVENT, &payload) {
            warn!(error = %e, session_id, "terminal-session-relocated emit failed");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_worktree_resolves_to_the_configured_root() {
        let root = Path::new("/repo");
        assert_eq!(
            worktree_id_for(root, &[], Path::new("/repo")).as_deref(),
            Some("/repo")
        );
    }

    #[test]
    fn linked_worktree_resolves_to_its_listed_path() {
        let root = Path::new("/repo");
        let listed = [PathBuf::from("/repo"), PathBuf::from("/repo-wt/feat")];
        assert_eq!(
            worktree_id_for(root, &listed, Path::new("/repo-wt/feat")).as_deref(),
            Some("/repo-wt/feat")
        );
    }

    #[test]
    fn foreign_tree_is_not_a_worktree_of_the_project() {
        let root = Path::new("/repo");
        let listed = [PathBuf::from("/repo"), PathBuf::from("/repo-wt/feat")];
        assert_eq!(
            worktree_id_for(root, &listed, Path::new("/elsewhere")),
            None
        );
    }

    #[test]
    fn tracker_reports_only_changes() {
        let tracker = SessionCwdTracker::default();
        assert!(matches!(tracker.changed("s", "/repo"), Ok(None)));
        tracker.record(
            "s",
            ObservedCwd {
                cwd: "/repo".into(),
                worktree: Some("/repo".into()),
                resolved: true,
            },
        );
        assert!(tracker.changed("s", "/repo").is_err());
        let prev = tracker.changed("s", "/repo-wt/feat").unwrap().unwrap();
        assert_eq!(prev.worktree.as_deref(), Some("/repo"));
        tracker.forget("s");
        assert!(matches!(tracker.changed("s", "/repo"), Ok(None)));
    }

    /// A crossing needs a previous observation whose worktree is known and
    /// differs. A lookup that timed out is no "outside the project": the
    /// next hook from the root must not drag a pane that `raum worktree
    /// create` moved into a worktree back to the root.
    #[test]
    fn only_a_move_between_known_worktrees_is_followed() {
        let seen = |worktree: Option<&str>, resolved: bool| ObservedCwd {
            cwd: "/repo/x".into(),
            worktree: worktree.map(str::to_string),
            resolved,
        };
        let wt = || Some("/repo-wt/feat".to_string());
        // First sighting: baseline only.
        assert_eq!(crossed_worktree(None, wt()), None);
        // Root → linked worktree: follow.
        assert_eq!(
            crossed_worktree(Some(&seen(Some("/repo"), true)), wt()).as_deref(),
            Some("/repo-wt/feat")
        );
        // Same worktree, or a cwd outside the project / not looked up now.
        assert_eq!(
            crossed_worktree(Some(&seen(Some("/repo-wt/feat"), true)), wt()),
            None
        );
        assert_eq!(
            crossed_worktree(Some(&seen(Some("/repo"), true)), None),
            None
        );
        // The previous lookup timed out: where it was is unknown.
        assert_eq!(
            crossed_worktree(Some(&seen(None, false)), Some("/repo".into())),
            None
        );
    }

    /// Real `git`: a directory inside a linked worktree resolves to that
    /// worktree, and one inside the main tree to the project root.
    #[test]
    fn resolves_directories_against_a_real_repository() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("repo");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = crate::git::git_cmd(&dir.to_string_lossy())
                .args(args)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.com")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .output()
                .expect("git");
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        git(&root, &["init", "-q"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let wt = tmp.path().join("wt");
        git(
            &root,
            &["worktree", "add", "-q", "-b", "feat", &wt.to_string_lossy()],
        );
        std::fs::create_dir_all(wt.join("nested")).unwrap();

        assert_eq!(
            resolve_worktree(&root, &root.join("src")),
            Some(root.to_string_lossy().into_owned())
        );
        let resolved = resolve_worktree(&root, &wt.join("nested")).expect("linked worktree");
        assert_eq!(canonical(Path::new(&resolved)), canonical(&wt));
        assert_eq!(resolve_worktree(&root, tmp.path()), None);
    }
}
